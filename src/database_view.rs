//! 编辑器区域里的数据库工作页：结构树、数据表格、查询结果和底部 SQL 控制台。

use std::{
    collections::{BTreeMap, HashSet, VecDeque},
    time::Instant,
};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant, ConfirmButton, ConfirmMode, IconButton},
    forms::{Input, InputEvent, TextInput},
    layout::Scrollbar,
    motion::{Spinner, SpinnerStyle},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
};
use gpui::{
    AnyElement, App, AppContext as _, Axis, Context, Entity, Focusable, IntoElement, ParentElement,
    Render, ScrollHandle, SharedString, Styled, Subscription, Window, div, prelude::*, px,
};
use jiff::{Timestamp, tz::TimeZone};

use crate::{
    database::{
        DatabaseConnection, DatabaseEvent, DatabaseEvents, DatabaseSession, DbQueryResult, DbTable,
        DbTableData, spawn,
    },
    glass,
};

/// 数据库工作页主区域的两个视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DatabaseTab {
    Data,
    Results,
}

/// 连接阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkState {
    Connecting,
    Ready,
    Error,
}

const SCHEMA_WIDTH: f32 = 248.0;
const CELL_MIN_WIDTH: f32 = 96.0;
const CELL_MAX_WIDTH: f32 = 320.0;
const ROW_HEIGHT: f32 = 30.0;
const GRID_HEADER_HEIGHT: f32 = 38.0;
const ROW_NUMBER_WIDTH: f32 = 44.0;
const CONSOLE_HEIGHT: f32 = 260.0;
const CONSOLE_HISTORY_LIMIT: usize = 40;

/// 控制台里的一条 SQL 执行记录。
struct ConsoleEntry {
    sql: String,
    time: String,
    message: SharedString,
    error: bool,
    running: bool,
    elapsed: Option<u128>,
}

impl ConsoleEntry {
    fn running(sql: String) -> Self {
        Self {
            sql,
            time: clock_label(),
            message: "执行中…".into(),
            error: false,
            running: true,
            elapsed: None,
        }
    }

    fn finish(&mut self, message: impl Into<SharedString>, error: bool, elapsed: Option<u128>) {
        self.message = message.into();
        self.error = error;
        self.running = false;
        self.elapsed = elapsed;
    }
}

/// 一个数据库连接对应的编辑器标签页。
pub struct DatabaseView {
    connection: DatabaseConnection,
    /// 只驻留内存，供连接失败后重试；不写入设置或日志。
    secret: String,
    session: Option<DatabaseSession>,
    state: LinkState,
    tables: Vec<DbTable>,
    collapsed: HashSet<String>,
    selected_table: Option<DbTable>,
    data: Option<DbTableData>,
    selected_row: Option<usize>,
    selected_cell: Option<usize>,
    edit_original: Option<String>,
    edit_null: bool,
    table_error: Option<SharedString>,
    mutation_pending: bool,
    edit_input: Entity<TextInput>,
    query_input: Entity<TextInput>,
    schema_filter: Entity<TextInput>,
    query_result: Option<DbQueryResult>,
    query_error: Option<SharedString>,
    query_running: bool,
    pending_query: Option<String>,
    query_started: Option<Instant>,
    console: VecDeque<ConsoleEntry>,
    console_open: bool,
    console_scroll: ScrollHandle,
    data_grid_scroll: ScrollHandle,
    result_grid_scroll: ScrollHandle,
    data_epoch: u64,
    query_epoch: u64,
    tab: DatabaseTab,
    message: Option<(SharedString, bool)>,
    preserve_message: bool,
    _edit_events: Subscription,
    _query_events: Subscription,
    _filter_events: Subscription,
}

impl DatabaseView {
    /// 建立数据库工作页并启动后台连接。
    pub fn new(
        connection: DatabaseConnection,
        secret: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let edit_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("单元格值")
                .label("单元格值")
        });
        let query_input = cx.new(|cx| {
            TextInput::new(window, cx)
                .multi_line(2, 4)
                .placeholder("SELECT * FROM table_name")
                .label("SQL 查询")
                .highlighter(|text, cx| {
                    let mut spans = Vec::new();
                    let mut offset = 0;
                    for line in text.split_inclusive('\n') {
                        let content = line.strip_suffix('\n').unwrap_or(line);
                        for (range, highlight) in
                            crate::syntax_plugins::highlight_line("query.sql", content, cx)
                        {
                            spans.push((offset + range.start..offset + range.end, highlight));
                        }
                        offset += line.len();
                    }
                    spans
                })
        });
        let schema_filter = cx.new(|cx| {
            TextInput::new(window, cx)
                .placeholder("筛选表")
                .label("筛选表")
        });
        let edit_events =
            cx.subscribe(&edit_input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Changed => cx.notify(),
                InputEvent::Submit => this.apply_cell(cx),
                _ => {}
            });
        let query_events = cx.subscribe(
            &query_input,
            |this, _, event: &InputEvent, cx| match event {
                InputEvent::Changed => cx.notify(),
                InputEvent::Submit => this.run_query(cx),
                _ => {}
            },
        );
        let filter_events = cx.subscribe(&schema_filter, |_, _, event: &InputEvent, cx| {
            if *event == InputEvent::Changed {
                cx.notify();
            }
        });
        let mut view = Self {
            connection,
            secret: secret.clone(),
            session: None,
            state: LinkState::Connecting,
            tables: Vec::new(),
            collapsed: HashSet::new(),
            selected_table: None,
            data: None,
            selected_row: None,
            selected_cell: None,
            edit_original: None,
            edit_null: false,
            table_error: None,
            mutation_pending: false,
            edit_input,
            query_input,
            schema_filter,
            query_result: None,
            query_error: None,
            query_running: false,
            pending_query: None,
            query_started: None,
            console: VecDeque::new(),
            console_open: f32::from(window.viewport_size().height) >= 640.0,
            console_scroll: ScrollHandle::new(),
            data_grid_scroll: ScrollHandle::new(),
            result_grid_scroll: ScrollHandle::new(),
            data_epoch: 0,
            query_epoch: 0,
            tab: DatabaseTab::Data,
            message: Some(("正在连接数据库…".into(), false)),
            preserve_message: false,
            _edit_events: edit_events,
            _query_events: query_events,
            _filter_events: filter_events,
        };
        view.start(secret, cx);
        view
    }

    fn start(&mut self, secret: String, cx: &mut Context<Self>) {
        match spawn(self.connection.clone(), secret) {
            Ok((session, events)) => {
                self.session = Some(session);
                self.listen(events, cx);
            }
            Err(error) => {
                self.state = LinkState::Error;
                self.message = Some((error.into(), true));
            }
        }
    }

    fn listen(&mut self, events: DatabaseEvents, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            while let Some(event) = events.recv().await {
                if this
                    .update(cx, |view, cx| view.handle_event(event, cx))
                    .is_err()
                {
                    return;
                }
            }
            let _ = this.update(cx, |view, cx| view.handle_disconnected(cx));
        })
        .detach();
    }

    fn handle_disconnected(&mut self, cx: &mut Context<Self>) {
        if self.state == LinkState::Error {
            return;
        }
        self.state = LinkState::Error;
        self.mutation_pending = false;
        let message: SharedString = "数据库连接已断开".into();
        if self.query_running {
            let elapsed = self
                .query_started
                .take()
                .map(|started| started.elapsed().as_millis());
            let fallback = self.pending_query.take();
            self.query_running = false;
            self.query_error = Some(message.clone());
            self.finish_console(fallback, message.clone(), true, elapsed);
        }
        self.message = Some((message, true));
        cx.notify();
    }

    /// 主动断开后台连接；关闭标签页时调用。
    pub fn shutdown(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
    }

    fn reconnect(&mut self, cx: &mut Context<Self>) {
        self.shutdown();
        self.state = LinkState::Connecting;
        self.tables.clear();
        self.data = None;
        self.selected_row = None;
        self.selected_cell = None;
        self.data_epoch = self.data_epoch.wrapping_add(1);
        self.data_grid_scroll = ScrollHandle::new();
        self.edit_original = None;
        self.edit_null = false;
        self.table_error = None;
        self.mutation_pending = false;
        self.preserve_message = false;
        self.query_running = false;
        self.pending_query = None;
        self.query_started = None;
        self.query_error = None;
        self.query_result = None;
        self.message = Some(("正在重新连接数据库…".into(), false));
        self.start(self.secret.clone(), cx);
        cx.notify();
    }

    fn handle_event(&mut self, event: DatabaseEvent, cx: &mut Context<Self>) {
        match event {
            DatabaseEvent::Connecting => {
                self.state = LinkState::Connecting;
                self.message = Some(("正在连接数据库…".into(), false));
            }
            DatabaseEvent::Connected { description } => {
                self.state = LinkState::Ready;
                self.message = Some((description.into(), false));
                if let Some(session) = &self.session {
                    session.load_schema();
                }
            }
            DatabaseEvent::Schema { tables } => {
                self.state = LinkState::Ready;
                self.tables = tables;
                if !self.query_running && self.query_result.is_none() {
                    self.message = Some(("已读取数据库结构".into(), false));
                }
                let missing = self
                    .selected_table
                    .as_ref()
                    .is_none_or(|selected| !self.tables.iter().any(|table| table == selected));
                if missing {
                    self.selected_table = self.tables.first().cloned();
                    self.data = None;
                    self.selected_row = None;
                    self.selected_cell = None;
                    self.edit_original = None;
                    self.edit_null = false;
                    self.table_error = None;
                    self.preserve_message = false;
                    self.edit_input
                        .update(cx, |input, cx| input.set_text("", cx));
                    self.data_epoch = self.data_epoch.wrapping_add(1);
                    self.data_grid_scroll = ScrollHandle::new();
                    if let (Some(table), Some(session)) = (&self.selected_table, &self.session) {
                        session.load_table(table.clone());
                    }
                } else if self.data.is_none() {
                    self.reload_table();
                }
            }
            DatabaseEvent::Table(data) => {
                if self
                    .selected_table
                    .as_ref()
                    .is_some_and(|selected| selected != &data.table)
                {
                    return;
                }
                self.selected_row = None;
                self.selected_cell = None;
                self.edit_input
                    .update(cx, |input, cx| input.set_text("", cx));
                self.edit_original = None;
                self.edit_null = false;
                self.table_error = None;
                let had_data = self.data.is_some();
                let row_count = data.rows.len();
                self.selected_table = Some(data.table.clone());
                self.data = Some(data);
                if self.tab == DatabaseTab::Data {
                    if self.preserve_message {
                        self.preserve_message = false;
                    } else if had_data {
                        self.message = Some(("表数据已更新".into(), false));
                    } else {
                        self.message = Some((format!("已读取 {row_count} 行").into(), false));
                    }
                }
            }
            DatabaseEvent::Query(result) => {
                let elapsed = self
                    .query_started
                    .take()
                    .map(|started| started.elapsed().as_millis());
                let fallback = self.pending_query.take();
                self.finish_console(fallback, result.message.clone(), false, elapsed);
                self.query_running = false;
                self.query_error = None;
                self.message = Some((result.message.clone().into(), false));
                self.query_result = Some(result);
                self.tab = DatabaseTab::Results;
                if let Some(session) = &self.session {
                    session.load_schema();
                }
                if self.selected_cell.is_none() {
                    self.reload_table();
                }
            }
            DatabaseEvent::Mutated { message } => {
                self.mutation_pending = false;
                self.preserve_message = true;
                self.message = Some((message.into(), false));
                self.reload_table();
            }
            DatabaseEvent::Error { context, message } => {
                if matches!(
                    context.as_str(),
                    "连接" | "更新单元格" | "插入行" | "删除行"
                ) {
                    self.mutation_pending = false;
                }
                if context == "读取表" {
                    self.table_error = Some(message.clone().into());
                }
                let fatal = context == "连接" || context.starts_with("创建 ODBC 环境");
                if fatal {
                    self.state = LinkState::Error;
                    if self.query_running {
                        let elapsed = self
                            .query_started
                            .take()
                            .map(|started| started.elapsed().as_millis());
                        let fallback = self.pending_query.take();
                        self.query_running = false;
                        self.query_error = Some(message.clone().into());
                        self.finish_console(fallback, message.clone(), true, elapsed);
                    }
                }
                if context == "执行 SQL" {
                    let elapsed = self
                        .query_started
                        .take()
                        .map(|started| started.elapsed().as_millis());
                    let fallback = self.pending_query.take();
                    self.query_running = false;
                    self.query_error = Some(message.clone().into());
                    self.tab = DatabaseTab::Results;
                    self.finish_console(fallback, message.clone(), true, elapsed);
                }
                self.message = Some((format!("{context}：{message}").into(), true));
            }
        }
        cx.notify();
    }

    fn finish_console(
        &mut self,
        fallback_sql: Option<String>,
        message: impl Into<SharedString>,
        error: bool,
        elapsed: Option<u128>,
    ) {
        let message = message.into();
        if let Some(entry) = self.console.iter_mut().rev().find(|entry| entry.running) {
            entry.finish(message, error, elapsed);
            return;
        }
        if let Some(sql) = fallback_sql {
            let mut entry = ConsoleEntry::running(sql);
            entry.finish(message, error, elapsed);
            self.push_console(entry);
        }
    }

    fn push_console(&mut self, entry: ConsoleEntry) {
        self.console.push_back(entry);
        while self.console.len() > CONSOLE_HISTORY_LIMIT {
            self.console.pop_front();
        }
        self.console_scroll.scroll_to_bottom();
    }

    fn reload_table(&self) {
        if let (Some(table), Some(session)) = (&self.selected_table, &self.session) {
            session.load_table(table.clone());
        }
    }

    fn select_table(&mut self, table: DbTable, cx: &mut Context<Self>) {
        self.selected_table = Some(table.clone());
        self.selected_row = None;
        self.selected_cell = None;
        self.edit_input
            .update(cx, |input, cx| input.set_text("", cx));
        self.edit_original = None;
        self.edit_null = false;
        self.table_error = None;
        self.data = None;
        self.data_epoch = self.data_epoch.wrapping_add(1);
        self.data_grid_scroll = ScrollHandle::new();
        self.preserve_message = false;
        self.tab = DatabaseTab::Data;
        self.message = Some((format!("正在读取 {}…", table.name).into(), false));
        if let Some(session) = &self.session {
            session.load_table(table);
        }
        cx.notify();
    }

    fn apply_cell(&mut self, cx: &mut Context<Self>) {
        if self.mutation_pending {
            self.message = Some(("上一项修改仍在执行".into(), true));
            cx.notify();
            return;
        }
        let Some(data) = &self.data else {
            return;
        };
        let (Some(row), Some(cell)) = (self.selected_row, self.selected_cell) else {
            return;
        };
        let Some(column) = data.columns.get(cell) else {
            return;
        };
        if column.primary {
            self.message = Some(("主键列不能在表格里直接修改".into(), true));
            cx.notify();
            return;
        }
        let keys = self.row_keys(row);
        if keys.is_empty() {
            self.message = Some(("表没有主键，无法定位要更新的行".into(), true));
            cx.notify();
            return;
        }
        let value = self.edit_input.read(cx).text().to_string();
        let unchanged = if self.edit_null {
            value.is_empty()
        } else {
            self.edit_original.as_deref() == Some(value.as_str())
        };
        if unchanged {
            self.message = Some(("值未修改".into(), false));
            cx.notify();
            return;
        }
        let Some(session) = &self.session else {
            return;
        };
        session.update_cell(data.table.clone(), column.name.clone(), value, keys);
        self.mutation_pending = true;
        self.message = Some(("正在更新单元格…".into(), false));
        cx.notify();
    }

    fn insert_row(&mut self, cx: &mut Context<Self>) {
        if self.mutation_pending {
            self.message = Some(("上一项修改仍在执行".into(), true));
            cx.notify();
            return;
        }
        let Some(data) = &self.data else {
            return;
        };
        if data.table.is_view() {
            self.message = Some(("视图不能插入记录".into(), true));
            cx.notify();
            return;
        }
        if let Some(session) = &self.session {
            session.insert_row(data.table.clone());
            self.mutation_pending = true;
            self.message = Some(("正在插入空行…".into(), false));
        }
        cx.notify();
    }

    fn delete_row(&mut self, cx: &mut Context<Self>) {
        if self.mutation_pending {
            self.message = Some(("上一项修改仍在执行".into(), true));
            cx.notify();
            return;
        }
        let Some(data) = &self.data else {
            return;
        };
        let Some(row) = self.selected_row else {
            self.message = Some(("先在数据表里选择一行".into(), true));
            cx.notify();
            return;
        };
        let keys = self.row_keys(row);
        if keys.is_empty() {
            self.message = Some(("表没有主键，无法删除行".into(), true));
            cx.notify();
            return;
        }
        if let Some(session) = &self.session {
            session.delete_row(data.table.clone(), keys);
            self.mutation_pending = true;
            self.message = Some(("正在删除行…".into(), false));
        }
        cx.notify();
    }

    fn row_keys(&self, row_index: usize) -> Vec<(String, String)> {
        let Some(data) = &self.data else {
            return Vec::new();
        };
        let Some(row) = data.rows.get(row_index) else {
            return Vec::new();
        };
        data.columns
            .iter()
            .enumerate()
            .filter(|(_, column)| column.primary)
            .filter_map(|(index, column)| {
                row.get(index)
                    .map(|value| (column.name.clone(), value.clone()))
            })
            .collect()
    }

    fn run_query(&mut self, cx: &mut Context<Self>) {
        if self.query_running {
            self.message = Some(("上一条 SQL 仍在执行".into(), true));
            cx.notify();
            return;
        }
        if self.state != LinkState::Ready {
            self.message = Some(("数据库尚未连接".into(), true));
            cx.notify();
            return;
        }
        let sql = self.query_input.read(cx).text().to_string();
        if sql.trim().is_empty() {
            self.message = Some(("SQL 不能为空".into(), true));
            cx.notify();
            return;
        }
        let Some(session) = self.session.clone() else {
            self.message = Some(("数据库会话不可用".into(), true));
            cx.notify();
            return;
        };
        self.query_running = true;
        self.query_started = Some(Instant::now());
        self.pending_query = Some(sql.clone());
        self.query_result = None;
        self.query_error = None;
        self.preserve_message = false;
        self.query_epoch = self.query_epoch.wrapping_add(1);
        self.result_grid_scroll = ScrollHandle::new();
        self.tab = DatabaseTab::Results;
        self.message = Some(("正在执行 SQL…".into(), false));
        self.push_console(ConsoleEntry::running(sql.clone()));
        session.execute(sql);
        cx.notify();
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let this = cx.entity();
        let (state_label, state_fg, state_bg) = match self.state {
            LinkState::Connecting => ("连接中", colors.warning, colors.warning_subtle),
            LinkState::Ready => ("已连接", colors.success, colors.success_subtle),
            LinkState::Error => ("连接失败", colors.danger, colors.danger_subtle),
        };
        let refresh = {
            let this = this.clone();
            IconButton::new("database-refresh", IconName::RefreshCw)
                .size(ControlSize::Sm)
                .tooltip("刷新结构与表数据")
                .disabled(self.state != LinkState::Ready)
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        if let Some(session) = &view.session {
                            session.load_schema();
                        }
                        view.reload_table();
                        view.table_error = None;
                        view.preserve_message = false;
                        view.message = Some(("正在刷新…".into(), false));
                        cx.notify();
                    });
                })
        };
        let action = if self.state == LinkState::Error {
            let this = this.clone();
            Button::new("database-retry", "重连")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .icon(IconName::RefreshCw)
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| view.reconnect(cx));
                })
                .into_any_element()
        } else {
            refresh.into_any_element()
        };
        div()
            .flex_none()
            .h(px(52.0))
            .px_5()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(colors.border)
            .bg(if transparent {
                gpui::transparent_black()
            } else {
                colors.surface
            })
            .child(
                div()
                    .flex_none()
                    .size(px(32.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded(theme.radius(Radius::Md))
                    .bg(colors.active)
                    .child(
                        Icon::new(IconName::Database)
                            .size(IconSize::Sm)
                            .color(colors.accent),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_0p5()
                    .min_w_0()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Sm))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child(self.connection.name.clone()),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child(format!(
                                "{} · {}",
                                self.connection.engine.label(),
                                self.connection.endpoint()
                            )),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex_none()
                    .h(px(24.0))
                    .px_2()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .rounded_full()
                    .bg(state_bg)
                    .child(div().size(px(6.0)).rounded_full().bg(state_fg))
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(state_fg)
                            .child(state_label),
                    ),
            )
            .child(action)
            .into_any_element()
    }

    fn schema_panel(&mut self, width: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let this = cx.entity();
        let filter = self.schema_filter.read(cx).text().trim().to_lowercase();
        let filtering = !filter.is_empty();
        let mut groups: BTreeMap<String, Vec<DbTable>> = BTreeMap::new();
        for table in &self.tables {
            if filtering && !table.name.to_lowercase().contains(&filter) {
                continue;
            }
            groups
                .entry(table.schema_label().to_string())
                .or_default()
                .push(table.clone());
        }
        let visible_count = groups.values().map(Vec::len).sum::<usize>();
        let total_count = self.tables.len();
        let mut rows: Vec<AnyElement> = Vec::new();
        for (schema, tables) in groups {
            let open = filtering || !self.collapsed.contains(&schema);
            let toggle = {
                let this = this.clone();
                let schema = schema.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    this.update(cx, |view, cx| {
                        if !view.collapsed.remove(&schema) {
                            view.collapsed.insert(schema.clone());
                        }
                        cx.notify();
                    });
                }
            };
            rows.push(
                div()
                    .id(SharedString::from(format!("database-schema-{schema}")))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .h(px(30.0))
                    .pl_3()
                    .pr_2()
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_muted)
                    .hover(move |row| row.bg(colors.hover))
                    .on_click(toggle)
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::Xs)
                        .color(colors.fg_subtle),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(schema),
                    )
                    .child(
                        div()
                            .flex_none()
                            .h(px(16.0))
                            .min_w(px(16.0))
                            .px_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(colors.hover)
                            .text_size(px(9.5))
                            .text_color(colors.fg_subtle)
                            .child(tables.len().to_string()),
                    )
                    .into_any_element(),
            );
            if open {
                for table in tables {
                    let selected = self
                        .selected_table
                        .as_ref()
                        .is_some_and(|selected| selected == &table);
                    let this = this.clone();
                    let table_for_click = table.clone();
                    rows.push(
                        div()
                            .id(SharedString::from(format!(
                                "database-table-{}-{}-{}",
                                table.catalog, table.schema, table.name
                            )))
                            .relative()
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(30.0))
                            .pl_6()
                            .pr_2()
                            .rounded(theme.radius(Radius::Sm))
                            .cursor_pointer()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(if selected { colors.fg } else { colors.fg_muted })
                            .when(selected, |row| row.bg(colors.active))
                            .when(!selected, |row| row.hover(move |row| row.bg(colors.hover)))
                            .on_click(move |_, _, cx| {
                                let table = table_for_click.clone();
                                this.update(cx, |view, cx| view.select_table(table, cx));
                            })
                            .when(selected, |row| {
                                row.child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .top(px(5.0))
                                        .bottom(px(5.0))
                                        .w(px(2.0))
                                        .rounded_full()
                                        .bg(colors.accent),
                                )
                            })
                            .child(
                                Icon::new(if table.is_view() {
                                    IconName::Eye
                                } else {
                                    IconName::Table
                                })
                                .size(IconSize::Xs)
                                .color(if selected {
                                    colors.accent
                                } else {
                                    colors.fg_subtle
                                }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(table.name.clone()),
                            )
                            .into_any_element(),
                    );
                }
            }
        }
        if rows.is_empty() {
            let (title, detail) = if self.state == LinkState::Connecting {
                ("正在读取结构…", "连接成功后会显示表和视图")
            } else if self.state == LinkState::Error {
                ("结构不可用", "连接失败，尚未读取数据库对象")
            } else if filtering {
                ("没有匹配的表", "请调整筛选关键词")
            } else {
                ("没有表或视图", "当前数据库没有可浏览的对象")
            };
            rows.push(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap_2()
                    .px_4()
                    .py_6()
                    .text_center()
                    .children((self.state == LinkState::Connecting).then(|| {
                        Spinner::new("database-schema-loading")
                            .style(SpinnerStyle::Dots)
                            .size(IconSize::Lg)
                            .color(colors.accent)
                    }))
                    .children((self.state != LinkState::Connecting).then(|| {
                        Icon::new(if self.state == LinkState::Error {
                            IconName::CircleAlert
                        } else {
                            IconName::Table
                        })
                        .size(IconSize::Lg)
                        .color(if self.state == LinkState::Error {
                            colors.danger
                        } else {
                            colors.fg_subtle
                        })
                    }))
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_muted)
                            .child(title),
                    )
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child(detail),
                    )
                    .into_any_element(),
            );
        }
        let count_text = if filtering {
            format!("{visible_count}/{total_count}")
        } else {
            total_count.to_string()
        };
        div()
            .flex_none()
            .w(px(width))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(colors.border)
            .bg(if transparent {
                gpui::transparent_black()
            } else {
                colors.surface
            })
            .child(
                div()
                    .flex_none()
                    .h(px(44.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.fg_subtle)
                            .child("结构"),
                    )
                    .child(
                        div()
                            .h(px(16.0))
                            .min_w(px(16.0))
                            .px_1()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_full()
                            .bg(colors.hover)
                            .text_size(px(9.5))
                            .text_color(colors.fg_subtle)
                            .child(count_text),
                    ),
            )
            .children((total_count > 0).then(|| {
                div().flex_none().px_3().pb_2().child(
                    Input::new(&self.schema_filter)
                        .size(ControlSize::Sm)
                        .prefix(
                            Icon::new(IconName::Search)
                                .size(IconSize::Xs)
                                .color(colors.fg_subtle),
                        )
                        .clearable(),
                )
            }))
            .child(
                div()
                    .id("database-schema-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(rows),
            )
            .into_any_element()
    }

    fn content_header(&self, compact: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let text_sm = theme.text_size(TextSize::Sm);
        let text_xs = theme.text_size(TextSize::Xs);
        let this = cx.entity();
        let data_active = self.tab == DatabaseTab::Data;
        let results_active = self.tab == DatabaseTab::Results;
        let data_count = self.data.as_ref().map(|data| data.rows.len());
        let result_count = self.query_result.as_ref().and_then(|result| {
            if !result.columns.is_empty() {
                Some(result.rows.len())
            } else if is_zero_row_query(result) {
                Some(0)
            } else {
                None
            }
        });
        let data_tab = {
            let this = this.clone();
            div()
                .id("database-tab-data")
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.0))
                .px_2()
                .rounded(theme.radius(Radius::Sm))
                .cursor_pointer()
                .text_size(text_sm)
                .text_color(if data_active {
                    colors.accent
                } else {
                    colors.fg_muted
                })
                .when(data_active, |tab| tab.bg(colors.active))
                .when(!data_active, |tab| {
                    tab.hover(move |style| style.bg(colors.hover))
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.tab = DatabaseTab::Data;
                        cx.notify();
                    });
                })
                .child(Icon::new(IconName::Table).size(IconSize::Xs))
                .child("数据")
                .children(data_count.map(|count| {
                    div()
                        .h(px(16.0))
                        .min_w(px(16.0))
                        .px_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(if data_active {
                            colors.surface
                        } else {
                            colors.hover
                        })
                        .text_size(px(9.5))
                        .text_color(if data_active {
                            colors.accent
                        } else {
                            colors.fg_subtle
                        })
                        .child(count.to_string())
                }))
        };
        let results_tab = {
            let this = this.clone();
            div()
                .id("database-tab-results")
                .flex()
                .items_center()
                .gap_1p5()
                .h(px(28.0))
                .px_2()
                .rounded(theme.radius(Radius::Sm))
                .cursor_pointer()
                .text_size(text_sm)
                .text_color(if results_active {
                    colors.accent
                } else {
                    colors.fg_muted
                })
                .when(results_active, |tab| tab.bg(colors.active))
                .when(!results_active, |tab| {
                    tab.hover(move |style| style.bg(colors.hover))
                })
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.tab = DatabaseTab::Results;
                        cx.notify();
                    });
                })
                .child(Icon::new(IconName::Terminal).size(IconSize::Xs))
                .child("结果")
                .children(result_count.map(|count| {
                    div()
                        .h(px(16.0))
                        .min_w(px(16.0))
                        .px_1()
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_full()
                        .bg(if results_active {
                            colors.surface
                        } else {
                            colors.hover
                        })
                        .text_size(px(9.5))
                        .text_color(if results_active {
                            colors.accent
                        } else {
                            colors.fg_subtle
                        })
                        .child(count.to_string())
                }))
        };
        let meta = match self.tab {
            DatabaseTab::Data => {
                let mut meta = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap();
                if let Some(table) = &self.selected_table {
                    meta = meta.child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .text_ellipsis()
                            .text_size(text_sm)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(colors.fg)
                            .child(table.name.clone()),
                    );
                    if let Some(data) = &self.data {
                        if !compact {
                            meta = meta.child(
                                div()
                                    .text_size(text_xs)
                                    .text_color(colors.fg_subtle)
                                    .child(format!("{} 行", data.rows.len())),
                            );
                        }
                        if table.is_view() {
                            meta = meta.child(if compact {
                                Icon::new(IconName::Eye)
                                    .size(IconSize::Xs)
                                    .color(colors.fg_subtle)
                                    .into_any_element()
                            } else {
                                div()
                                    .px_1p5()
                                    .h(px(18.0))
                                    .flex()
                                    .items_center()
                                    .rounded_full()
                                    .bg(colors.hover)
                                    .text_size(px(9.5))
                                    .text_color(colors.fg_muted)
                                    .child("视图")
                                    .into_any_element()
                            });
                        }
                        if data.truncated {
                            meta = meta.child(if compact {
                                Icon::new(IconName::TriangleAlert)
                                    .size(IconSize::Xs)
                                    .color(colors.warning)
                                    .into_any_element()
                            } else {
                                div()
                                    .px_1p5()
                                    .h(px(18.0))
                                    .flex()
                                    .items_center()
                                    .rounded_full()
                                    .bg(colors.warning_subtle)
                                    .text_size(px(9.5))
                                    .text_color(colors.warning)
                                    .child("仅显示前 200 行")
                                    .into_any_element()
                            });
                        }
                    }
                } else {
                    meta = meta.child(
                        div()
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .child("未选择表"),
                    );
                }
                meta.into_any_element()
            }
            DatabaseTab::Results => {
                if self.query_running {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(text_xs)
                        .text_color(colors.fg_muted)
                        .child(
                            Spinner::new("database-query-header-spinner")
                                .style(SpinnerStyle::Dots)
                                .size(IconSize::Xs)
                                .color(colors.accent),
                        )
                        .child("正在执行 SQL…")
                        .into_any_element()
                } else if self.query_error.is_some() {
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_size(text_xs)
                        .text_color(colors.danger)
                        .child(Icon::new(IconName::CircleAlert).size(IconSize::Xs))
                        .child("查询失败")
                        .into_any_element()
                } else if let Some(result) = &self.query_result {
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child(if result.columns.is_empty() {
                            if is_zero_row_query(result) {
                                "查询返回 0 行".to_string()
                            } else {
                                "无结果集".to_string()
                            }
                        } else {
                            format!("{} 行 · {} 列", result.rows.len(), result.columns.len())
                        })
                        .into_any_element()
                } else {
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child("尚无结果")
                        .into_any_element()
                }
            }
        };
        let actions = match self.tab {
            DatabaseTab::Data => {
                let is_view = self.data.as_ref().is_some_and(|data| data.table.is_view());
                let has_primary = self
                    .data
                    .as_ref()
                    .is_some_and(|data| data.columns.iter().any(|column| column.primary));
                let can_insert = self.data.is_some() && !is_view && !self.mutation_pending;
                let can_delete = self.selected_row.is_some()
                    && self.data.is_some()
                    && !is_view
                    && has_primary
                    && !self.mutation_pending;
                let insert_tip = if self.mutation_pending {
                    "正在处理上一项修改"
                } else if is_view {
                    "视图不能插入行"
                } else {
                    "新增行"
                };
                let delete_tip = if self.mutation_pending {
                    "正在处理上一项修改"
                } else if is_view {
                    "视图不能删除行"
                } else if !has_primary {
                    "表没有主键，无法删除行"
                } else {
                    "先选择一行"
                };
                let this_insert = this.clone();
                let insert = IconButton::new("database-insert-row", IconName::Plus)
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Secondary)
                    .tooltip(insert_tip)
                    .disabled(!can_insert)
                    .on_click(move |_, _, cx| {
                        this_insert.update(cx, |view, cx| view.insert_row(cx));
                    });
                let delete = if can_delete {
                    let this_delete = this.clone();
                    ConfirmButton::new("database-delete-row", "删除", ConfirmMode::Twice)
                        .armed_label("确认")
                        .size(ControlSize::Sm)
                        .on_confirm(move |_, cx| {
                            this_delete.update(cx, |view, cx| view.delete_row(cx));
                        })
                        .into_any_element()
                } else {
                    IconButton::new("database-delete-row-disabled", IconName::Trash2)
                        .size(ControlSize::Sm)
                        .tooltip(delete_tip)
                        .disabled(true)
                        .into_any_element()
                };
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(insert)
                    .child(delete)
                    .into_any_element()
            }
            DatabaseTab::Results => div().into_any_element(),
        };
        div()
            .flex_none()
            .h(px(46.0))
            .px_4()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(colors.border)
            .bg(if transparent {
                gpui::transparent_black()
            } else {
                colors.surface
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(data_tab)
                    .child(results_tab),
            )
            .child(div().flex_1())
            .child(meta)
            .child(actions)
            .into_any_element()
    }

    fn data_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let grid_bg = if transparent {
            gpui::transparent_black()
        } else {
            colors.sunken
        };
        let text_xs = theme.text_size(TextSize::Xs);
        let Some(data) = &self.data else {
            let failed = self.table_error.is_some();
            let (icon, title, detail) = match (&self.selected_table, self.state, failed) {
                (Some(table), _, true) => (
                    IconName::CircleAlert,
                    format!("读取 {} 失败", table.name),
                    self.table_error
                        .clone()
                        .map(|error| error.to_string())
                        .unwrap_or_else(|| "查看下方状态栏的错误信息。".to_string()),
                ),
                (None, LinkState::Error, _) => (
                    IconName::CircleAlert,
                    "连接失败".to_string(),
                    "点击右上角“重连”后再浏览表数据。".to_string(),
                ),
                (None, LinkState::Connecting, _) => (
                    IconName::Table,
                    "正在连接数据库…".to_string(),
                    "连接成功后会读取数据库结构。".to_string(),
                ),
                (Some(table), LinkState::Error, false) => (
                    IconName::CircleAlert,
                    format!("{} 不可用", table.name),
                    "连接已断开，请先在右上角重连。".to_string(),
                ),
                (Some(table), _, false) => (
                    IconName::Table,
                    format!("正在读取 {}…", table.name),
                    "正在加载表数据。".to_string(),
                ),
                (None, _, _) => (
                    IconName::Table,
                    "未选择表".to_string(),
                    "从左侧结构树选择一张表或视图。".to_string(),
                ),
            };
            let show_spinner =
                self.selected_table.is_some() && !failed && self.state == LinkState::Ready;
            let show_icon = !show_spinner;
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_6()
                .text_center()
                .children(show_spinner.then(|| {
                    Spinner::new("database-table-loading")
                        .style(SpinnerStyle::Dots)
                        .size(IconSize::Lg)
                        .color(colors.accent)
                }))
                .children(show_icon.then(|| {
                    Icon::new(icon).size(IconSize::Lg).color(
                        if failed || self.state == LinkState::Error {
                            colors.danger
                        } else {
                            colors.fg_subtle
                        },
                    )
                }))
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child(title),
                )
                .child(
                    div()
                        .max_w(px(560.0))
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .line_clamp(4)
                        .child(detail),
                )
                .into_any_element();
        };
        let columns = data.columns.clone();
        let rows = data.rows.clone();
        let selected_row = self.selected_row;
        let selected_cell = self.selected_cell;
        let row_count = rows.len();
        let is_view = data.table.is_view();
        let has_primary = columns.iter().any(|column| column.primary);
        let editable = !is_view && has_primary;
        let read_only_reason = if is_view {
            "视图只读"
        } else {
            "表没有主键，不能直接编辑"
        };
        let widths: Vec<f32> = columns
            .iter()
            .enumerate()
            .map(|(index, column)| column_width(&column.name, &rows, index))
            .collect();
        let total_width = ROW_NUMBER_WIDTH + widths.iter().sum::<f32>();
        let this = cx.entity();
        let grid = {
            let this = this.clone();
            let columns_for_header = columns.clone();
            let widths_for_header = widths.clone();
            let header = div()
                .flex()
                .flex_none()
                .w_full()
                .h(px(GRID_HEADER_HEIGHT))
                .bg(grid_bg)
                .border_b_1()
                .border_color(colors.border)
                .child(
                    div()
                        .flex_none()
                        .w(px(ROW_NUMBER_WIDTH))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .pr_2()
                        .border_r_1()
                        .border_color(colors.border)
                        .bg(grid_bg)
                        .text_size(px(10.0))
                        .text_color(colors.fg_subtle)
                        .child("#"),
                )
                .children(
                    columns_for_header
                        .iter()
                        .enumerate()
                        .map(|(index, column)| {
                            div()
                                .flex_none()
                                .w(px(widths_for_header[index]))
                                .h_full()
                                .flex()
                                .flex_col()
                                .justify_center()
                                .gap_0p5()
                                .px_3()
                                .border_r_1()
                                .border_color(colors.border)
                                .bg(grid_bg)
                                .overflow_hidden()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .min_w_0()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(text_xs)
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(colors.fg)
                                        .child(column.name.clone())
                                        .children(column.primary.then(|| {
                                            div().flex_none().child(
                                                Icon::new(IconName::Key)
                                                    .size(IconSize::Xs)
                                                    .color(colors.warning),
                                            )
                                        })),
                                )
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(10.0))
                                        .text_color(colors.fg_subtle)
                                        .child(column.type_name.clone()),
                                )
                        }),
                )
                .child(div().flex_1().min_w_0().h_full().bg(grid_bg));
            let body_rows = rows.iter().enumerate().map(|(row_index, row)| {
                let highlighted = selected_row == Some(row_index);
                let cells = row.iter().enumerate().map(|(cell_index, value)| {
                    let this = this.clone();
                    let value_for_edit = value.clone();
                    let cell_primary = columns.get(cell_index).is_some_and(|column| column.primary);
                    let cell_selected =
                        selected_row == Some(row_index) && selected_cell == Some(cell_index);
                    div()
                        .id(SharedString::from(format!(
                            "database-cell-{row_index}-{cell_index}"
                        )))
                        .flex_none()
                        .w(px(widths[cell_index]))
                        .h(px(ROW_HEIGHT))
                        .flex()
                        .items_center()
                        .px_3()
                        .border_r_1()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(row_index % 2 == 1, |cell| cell.bg(grid_bg))
                        .when(highlighted, |cell| cell.bg(colors.active))
                        .when(cell_selected, |cell| {
                            cell.bg(colors.active).border_1().border_color(colors.focus)
                        })
                        .when(!cell_selected && !highlighted, |cell| {
                            cell.hover(move |cell| cell.bg(colors.hover))
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(text_xs)
                        .text_color(if value == "NULL" {
                            colors.fg_subtle
                        } else {
                            colors.fg
                        })
                        .cursor_pointer()
                        .on_click(move |_, window, cx| {
                            let value = value_for_edit.clone();
                            this.update(cx, |view, cx| {
                                if !editable {
                                    view.selected_row = Some(row_index);
                                    view.selected_cell = None;
                                    view.edit_original = None;
                                    view.edit_null = false;
                                    view.message = Some((read_only_reason.into(), true));
                                    cx.notify();
                                    return;
                                }
                                let is_null = value == "NULL";
                                view.selected_row = Some(row_index);
                                view.selected_cell = Some(cell_index);
                                view.edit_original = Some(if is_null {
                                    String::new()
                                } else {
                                    value.clone()
                                });
                                view.edit_null = is_null;
                                view.edit_input.update(cx, |input, cx| {
                                    input.set_disabled(cell_primary, cx);
                                    input.set_text(if is_null { String::new() } else { value }, cx);
                                });
                                if !cell_primary {
                                    let focus = view.edit_input.read(cx).focus_handle(cx);
                                    window.focus(&focus, cx);
                                }
                                cx.notify();
                            });
                        })
                        .child(if value == "NULL" {
                            "NULL".to_string()
                        } else {
                            value.clone()
                        })
                        .into_any_element()
                });
                div()
                    .flex()
                    .flex_none()
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .child(
                        div()
                            .flex_none()
                            .w(px(ROW_NUMBER_WIDTH))
                            .h_full()
                            .flex()
                            .items_center()
                            .justify_end()
                            .pr_2()
                            .border_r_1()
                            .border_b_1()
                            .border_color(colors.border)
                            .when(row_index % 2 == 1, |cell| cell.bg(grid_bg))
                            .when(highlighted, |cell| cell.bg(colors.active))
                            .text_size(px(10.0))
                            .text_color(if highlighted {
                                colors.accent
                            } else {
                                colors.fg_subtle
                            })
                            .child((row_index + 1).to_string()),
                    )
                    .children(cells)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .border_b_1()
                            .border_color(colors.border)
                            .when(row_index % 2 == 1, |cell| cell.bg(grid_bg))
                            .when(highlighted, |cell| cell.bg(colors.active)),
                    )
                    .into_any_element()
            });
            let body = div()
                .flex()
                .flex_col()
                .min_w_full()
                .children(body_rows)
                .children((row_count == 0).then(|| {
                    div()
                        .w_full()
                        .h(px(84.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child("这张表还没有记录")
                }))
                .into_any_element();
            div()
                .id("database-data-grid")
                .flex_1()
                .min_w_0()
                .min_h_0()
                .overflow_x_scroll()
                .track_scroll(&self.data_grid_scroll)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .h_full()
                        .w_full()
                        .min_w(px(total_width))
                        .child(header)
                        .child(
                            div()
                                .id(SharedString::from(format!(
                                    "database-data-grid-body-{}",
                                    self.data_epoch
                                )))
                                .flex_1()
                                .min_h_0()
                                .overflow_y_scroll()
                                .child(body),
                        ),
                )
                .into_any_element()
        };
        let editor = if !editable {
            None
        } else {
            selected_cell.and_then(|cell| {
                let column = columns.get(cell)?;
                let this_apply = this.clone();
                let this_cancel = this.clone();
                let current = self.edit_input.read(cx).text().to_string();
                let unchanged = if self.edit_null {
                    current.is_empty()
                } else {
                    self.edit_original.as_deref() == Some(current.as_str())
                };
                let apply = Button::new("database-cell-apply", "应用")
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Primary)
                    .disabled(column.primary || self.mutation_pending || unchanged)
                    .on_click(move |_, _, cx| {
                        this_apply.update(cx, |view, cx| view.apply_cell(cx));
                    });
                let cancel = Button::new("database-cell-cancel", "取消")
                    .size(ControlSize::Sm)
                    .variant(ButtonVariant::Ghost)
                    .on_click(move |_, _, cx| {
                        this_cancel.update(cx, |view, cx| {
                            view.selected_cell = None;
                            view.edit_original = None;
                            view.edit_null = false;
                            cx.notify();
                        });
                    });
                Some(
                    div()
                        .flex_none()
                        .flex()
                        .items_end()
                        .gap_3()
                        .px_4()
                        .py_2()
                        .border_t_1()
                        .border_color(colors.border)
                        .bg(if transparent {
                            gpui::transparent_black()
                        } else {
                            colors.surface
                        })
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w_0()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(text_xs)
                                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                                .text_color(colors.fg)
                                                .child(format!("编辑 {}", column.name)),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .text_size(px(10.0))
                                                .text_color(if column.primary {
                                                    colors.warning
                                                } else {
                                                    colors.fg_subtle
                                                })
                                                .child(if column.primary {
                                                    "主键列只读".to_string()
                                                } else if self.edit_null {
                                                    format!("NULL · {}", column.type_name)
                                                } else {
                                                    column.type_name.clone()
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .min_w_0()
                                        .child(Input::new(&self.edit_input).size(ControlSize::Sm)),
                                ),
                        )
                        .child(apply)
                        .child(cancel)
                        .into_any_element(),
                )
            })
        };
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex_col()
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .flex_col()
                    .child(grid)
                    .child(
                        Scrollbar::new(
                            "database-data-hscroll",
                            &self.data_grid_scroll,
                            Axis::Horizontal,
                        )
                        .auto(),
                    ),
            )
            .children(editor)
            .into_any_element()
    }

    fn result_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        if self.query_running {
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .text_center()
                .child(
                    Spinner::new("database-query-loading")
                        .style(SpinnerStyle::Dots)
                        .size(IconSize::Lg)
                        .color(colors.accent),
                )
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child("正在执行 SQL…"),
                )
                .child(
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child("结果会显示在这里。"),
                )
                .into_any_element();
        }
        if let Some(error) = &self.query_error {
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_8()
                .text_center()
                .child(
                    Icon::new(IconName::CircleAlert)
                        .size(IconSize::Lg)
                        .color(colors.danger),
                )
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child("查询失败"),
                )
                .child(
                    div()
                        .max_w(px(560.0))
                        .text_size(text_xs)
                        .text_color(colors.danger)
                        .line_clamp(4)
                        .child(error.clone()),
                )
                .into_any_element();
        }
        let Some(result) = &self.query_result else {
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_6()
                .text_center()
                .child(
                    Icon::new(IconName::Terminal)
                        .size(IconSize::Lg)
                        .color(colors.fg_subtle),
                )
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child("还没有查询结果"),
                )
                .child(div().text_size(text_xs).text_color(colors.fg_subtle).child(
                    if self.state == LinkState::Error {
                        "连接失败，请先在右上角重连。"
                    } else if self.console_open {
                        "在下方控制台输入 SQL，Ctrl/Cmd+Enter 运行。"
                    } else {
                        "展开下方 SQL 控制台后输入 SQL。"
                    },
                ))
                .into_any_element();
        };
        if result.columns.is_empty() {
            return div()
                .flex()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .px_6()
                .text_center()
                .child(
                    Icon::new(IconName::CircleCheck)
                        .size(IconSize::Lg)
                        .color(colors.success),
                )
                .child(
                    div()
                        .text_size(theme.text_size(TextSize::Sm))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(colors.fg)
                        .child(if is_zero_row_query(result) {
                            "查询成功"
                        } else {
                            "语句执行成功"
                        }),
                )
                .child(
                    div()
                        .text_size(text_xs)
                        .text_color(colors.fg_subtle)
                        .child(result.message.clone()),
                )
                .into_any_element();
        }
        self.result_table(result, cx)
    }

    fn result_table(&self, result: &DbQueryResult, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        let transparent = glass::translucent(cx);
        let grid_bg = if transparent {
            gpui::transparent_black()
        } else {
            colors.sunken
        };
        let columns = &result.columns;
        let rows = &result.rows;
        let widths: Vec<f32> = columns
            .iter()
            .enumerate()
            .map(|(index, column)| column_width(column, rows, index))
            .collect();
        let total_width = ROW_NUMBER_WIDTH + widths.iter().sum::<f32>();
        let header = div()
            .flex()
            .flex_none()
            .w_full()
            .h(px(GRID_HEADER_HEIGHT))
            .bg(grid_bg)
            .border_b_1()
            .border_color(colors.border)
            .child(
                div()
                    .flex_none()
                    .w(px(ROW_NUMBER_WIDTH))
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .pr_2()
                    .border_r_1()
                    .border_color(colors.border)
                    .bg(grid_bg)
                    .text_size(px(10.0))
                    .text_color(colors.fg_subtle)
                    .child("#"),
            )
            .children(columns.iter().enumerate().map(|(index, column)| {
                div()
                    .flex_none()
                    .w(px(widths[index]))
                    .h_full()
                    .flex()
                    .items_center()
                    .px_3()
                    .border_r_1()
                    .border_color(colors.border)
                    .bg(grid_bg)
                    .text_size(text_xs)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colors.fg)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(column.clone())
            }))
            .child(div().flex_1().min_w_0().h_full().bg(grid_bg));
        let rows = rows.iter().enumerate().map(|(row_index, row)| {
            div()
                .flex()
                .flex_none()
                .w_full()
                .h(px(ROW_HEIGHT))
                .child(
                    div()
                        .flex_none()
                        .w(px(ROW_NUMBER_WIDTH))
                        .h_full()
                        .flex()
                        .items_center()
                        .justify_end()
                        .pr_2()
                        .border_r_1()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(row_index % 2 == 1, |cell| cell.bg(grid_bg))
                        .text_size(px(10.0))
                        .text_color(colors.fg_subtle)
                        .child((row_index + 1).to_string()),
                )
                .children(row.iter().enumerate().map(|(cell_index, value)| {
                    div()
                        .flex_none()
                        .w(px(widths[cell_index]))
                        .h_full()
                        .flex()
                        .items_center()
                        .px_3()
                        .border_r_1()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(row_index % 2 == 1, |cell| cell.bg(grid_bg))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(text_xs)
                        .text_color(if value == "NULL" {
                            colors.fg_subtle
                        } else {
                            colors.fg
                        })
                        .child(if value == "NULL" {
                            "NULL".to_string()
                        } else {
                            value.clone()
                        })
                }))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(row_index % 2 == 1, |cell| cell.bg(grid_bg)),
                )
        });
        let body = div()
            .flex()
            .flex_col()
            .min_w_full()
            .children(rows)
            .children(result.rows.is_empty().then(|| {
                div()
                    .w_full()
                    .h(px(84.0))
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("查询没有返回行")
            }))
            .into_any_element();
        let grid = div()
            .id("database-query-result")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_x_scroll()
            .track_scroll(&self.result_grid_scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .h_full()
                    .w_full()
                    .min_w(px(total_width))
                    .child(header)
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "database-query-result-body-{}",
                                self.query_epoch
                            )))
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(body),
                    ),
            );
        div()
            .relative()
            .flex()
            .flex_1()
            .min_h_0()
            .flex_col()
            .child(grid)
            .child(
                Scrollbar::new(
                    "database-query-hscroll",
                    &self.result_grid_scroll,
                    Axis::Horizontal,
                )
                .auto(),
            )
            .into_any_element()
    }

    fn console_panel(&mut self, height: f32, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let panel_bg = if transparent {
            gpui::transparent_black()
        } else {
            colors.surface
        };
        let log_bg = if transparent {
            gpui::transparent_black()
        } else {
            colors.sunken
        };
        let mono = theme.mono_family.clone();
        let text_xs = theme.text_size(TextSize::Xs);
        let this = cx.entity();
        let clear = {
            let this = this.clone();
            IconButton::new("database-console-clear", IconName::Trash2)
                .size(ControlSize::Sm)
                .tooltip("清空控制台")
                .disabled(self.console.is_empty())
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.console.clear();
                        view.pending_query = None;
                        view.message = Some(("控制台已清空".into(), false));
                        cx.notify();
                    });
                })
        };
        let toggle = {
            let this = this.clone();
            let (icon, tip) = if self.console_open {
                (IconName::ChevronDown, "收起 SQL 控制台")
            } else {
                (IconName::ChevronUp, "展开 SQL 控制台")
            };
            IconButton::new("database-console-toggle", icon)
                .size(ControlSize::Sm)
                .tooltip(tip)
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| {
                        view.console_open = !view.console_open;
                        cx.notify();
                    });
                })
        };
        let header = div()
            .flex_none()
            .h(px(38.0))
            .px_4()
            .flex()
            .items_center()
            .gap_2()
            .border_b_1()
            .border_color(colors.border)
            .bg(panel_bg)
            .child(
                Icon::new(IconName::Terminal)
                    .size(IconSize::Xs)
                    .color(colors.accent),
            )
            .child(
                div()
                    .text_size(text_xs)
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colors.fg)
                    .child("SQL 控制台"),
            )
            .children((!self.console.is_empty()).then(|| {
                div()
                    .h(px(16.0))
                    .min_w(px(16.0))
                    .px_1()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(colors.hover)
                    .text_size(px(9.5))
                    .text_color(colors.fg_subtle)
                    .child(self.console.len().to_string())
            }))
            .child(div().flex_1())
            .children(self.query_running.then(|| {
                div()
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .text_size(text_xs)
                    .text_color(colors.fg_muted)
                    .child(
                        Spinner::new("database-console-spinner")
                            .style(SpinnerStyle::Dots)
                            .size(IconSize::Xs)
                            .color(colors.accent),
                    )
                    .child("执行中")
            }))
            .child(clear)
            .child(toggle);
        if !self.console_open {
            return div()
                .flex_none()
                .h(px(38.0))
                .flex()
                .flex_col()
                .border_t_1()
                .border_color(colors.border)
                .bg(panel_bg)
                .child(header)
                .into_any_element();
        }
        let entries: Vec<AnyElement> = self
            .console
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                let this = this.clone();
                let sql = entry.sql.clone();
                let (status, status_color) = if entry.running {
                    ("执行中…".to_string(), colors.accent)
                } else if entry.error {
                    (entry.message.to_string(), colors.danger)
                } else {
                    (entry.message.to_string(), colors.success)
                };
                let detail = match entry.elapsed {
                    Some(elapsed) => format!("{status} · {}", format_elapsed(elapsed)),
                    None => status,
                };
                div()
                    .id(SharedString::from(format!(
                        "database-console-entry-{index}"
                    )))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .px_4()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .cursor_pointer()
                    .hover(move |row| row.bg(colors.hover))
                    .on_click(move |_, window, cx| {
                        let sql = sql.clone();
                        this.update(cx, |view, cx| {
                            view.query_input.update(cx, |input, cx| {
                                input.set_text(sql.clone(), cx);
                            });
                            let focus = view.query_input.read(cx).focus_handle(cx);
                            window.focus(&focus, cx);
                            cx.notify();
                        });
                    })
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_2()
                            .child(
                                div()
                                    .flex_none()
                                    .pt(px(1.0))
                                    .font_family(mono.clone())
                                    .text_size(px(9.5))
                                    .text_color(colors.fg_subtle)
                                    .child(entry.time.clone()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .pt(px(0.5))
                                    .font_family(mono.clone())
                                    .text_size(px(10.0))
                                    .text_color(colors.accent)
                                    .child("sql>"),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(mono.clone())
                                    .text_size(px(11.0))
                                    .text_color(colors.fg)
                                    .whitespace_normal()
                                    .line_clamp(3)
                                    .child(entry.sql.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .pl(px(58.0))
                            .children(entry.running.then(|| {
                                Spinner::new(("database-console-entry-spinner", index))
                                    .style(SpinnerStyle::Dots)
                                    .size(IconSize::Xs)
                                    .color(colors.accent)
                            }))
                            .children((!entry.running).then(|| {
                                Icon::new(if entry.error {
                                    IconName::CircleAlert
                                } else {
                                    IconName::CircleCheck
                                })
                                .size(IconSize::Xs)
                                .color(status_color)
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .text_size(text_xs)
                                    .text_color(status_color)
                                    .child(detail),
                            ),
                    )
                    .into_any_element()
            })
            .collect();
        let (empty_text, empty_color) = match self.state {
            LinkState::Connecting => ("正在连接数据库…", colors.warning),
            LinkState::Error => ("连接失败，请先在右上角重连。", colors.danger),
            LinkState::Ready => ("输入 SQL 后按 Ctrl/Cmd+Enter 运行", colors.fg_subtle),
        };
        let prompt_color = if self.state == LinkState::Error {
            colors.danger
        } else {
            colors.accent
        };
        let log = if entries.is_empty() {
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .justify_end()
                .bg(log_bg)
                .px_4()
                .pb_3()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .font_family(mono.clone())
                        .text_size(text_xs)
                        .child(div().flex_none().text_color(prompt_color).child("sql>"))
                        .child(div().min_w_0().text_color(empty_color).child(empty_text)),
                )
                .into_any_element()
        } else {
            let body = div()
                .flex()
                .flex_col()
                .min_h_full()
                .justify_end()
                .children(entries);
            div()
                .id("database-console-log")
                .flex()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.console_scroll)
                .bg(log_bg)
                .child(body)
                .into_any_element()
        };
        let query_empty = self.query_input.read(cx).text().trim().is_empty();
        let run_disabled = self.query_running || self.state != LinkState::Ready || query_empty;
        let hint = (!self.console.is_empty()).then_some("Ctrl/Cmd+Enter 运行 · 点击上方历史可回填");
        let run = {
            let this = this.clone();
            Button::new("database-run-sql", "运行")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .icon(IconName::Play)
                .disabled(run_disabled)
                .on_click(move |_, _, cx| {
                    this.update(cx, |view, cx| view.run_query(cx));
                })
        };
        let composer = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .px_4()
            .pt_2()
            .pb_3()
            .bg(panel_bg)
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_2()
                    .child(
                        div()
                            .flex_none()
                            .w(px(16.0))
                            .pt(px(5.0))
                            .font_family(mono.clone())
                            .text_size(text_xs)
                            .text_color(colors.accent)
                            .child("›"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(mono.clone())
                            .child(Input::new(&self.query_input).size(ControlSize::Sm)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pl(px(24.0))
                            .text_size(text_xs)
                            .text_color(colors.fg_subtle)
                            .children(hint),
                    )
                    .child(run),
            );
        div()
            .flex_none()
            .h(px(height))
            .flex()
            .flex_col()
            .border_t_1()
            .border_color(colors.border)
            .bg(panel_bg)
            .child(header)
            .child(log)
            .child(composer)
            .into_any_element()
    }

    fn status_line(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let transparent = glass::translucent(cx);
        let (text, error) = self
            .message
            .clone()
            .unwrap_or_else(|| (SharedString::from("就绪"), false));
        let ink = if error {
            colors.danger
        } else {
            colors.fg_subtle
        };
        div()
            .flex_none()
            .h(px(26.0))
            .px_4()
            .flex()
            .items_center()
            .gap_1p5()
            .border_t_1()
            .border_color(colors.border)
            .bg(if transparent {
                gpui::transparent_black()
            } else {
                colors.surface
            })
            .text_size(theme.text_size(TextSize::Xs))
            .text_color(ink)
            .child(
                Icon::new(if error {
                    IconName::CircleAlert
                } else {
                    IconName::Info
                })
                .size(IconSize::Xs)
                .color(ink),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(text),
            )
            .into_any_element()
    }
}

impl Render for DatabaseView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        // 控制台随窗口高度收缩，避免小窗口里把数据表压到只剩表头。
        let viewport = window.viewport_size();
        let console_height = (f32::from(viewport.height) * 0.32).clamp(190.0, CONSOLE_HEIGHT);
        let compact_header = f32::from(viewport.width) < 1080.0;
        let schema_width = if compact_header { 200.0 } else { SCHEMA_WIDTH };
        let content = match self.tab {
            DatabaseTab::Data => self.data_panel(cx),
            DatabaseTab::Results => self.result_panel(cx),
        };
        div()
            .id("database-view")
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.bg)
            .text_color(colors.fg)
            .child(self.header(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(self.schema_panel(schema_width, cx))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex_col()
                            .child(self.content_header(compact_header, cx))
                            .child(content)
                            .child(self.status_line(cx)),
                    ),
            )
            .child(self.console_panel(console_height, cx))
            .into_any_element()
    }
}

/// 按表头和样本行估算列宽，避免所有列都挤在 170 px。
fn column_width(name: &str, rows: &[Vec<String>], index: usize) -> f32 {
    let name_units = display_units(name);
    let sample_units = rows
        .iter()
        .take(80)
        .filter_map(|row| row.get(index))
        .map(|value| display_units(value))
        .max()
        .unwrap_or(0);
    let units = name_units.max(sample_units).max(8) as f32;
    (units * 7.0 + 32.0).clamp(CELL_MIN_WIDTH, CELL_MAX_WIDTH)
}

/// 估算列宽时把中日韩宽字符按两格计算。
fn display_units(value: &str) -> usize {
    value
        .chars()
        .map(|ch| if is_wide_char(ch) { 2 } else { 1 })
        .sum()
}

fn is_wide_char(ch: char) -> bool {
    matches!(
        ch as u32,
        0x1100..=0x115F
            | 0x2E80..=0xA4CF
            | 0xAC00..=0xD7A3
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE19
            | 0xFE30..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
    )
}

fn clock_label() -> String {
    Timestamp::now()
        .to_zoned(TimeZone::system())
        .strftime("%H:%M:%S")
        .to_string()
}

/// SQLx 在零行结果时拿不到列名；用后台的查询消息区分“查询返回 0 行”和真正的无结果集语句。
fn is_zero_row_query(result: &DbQueryResult) -> bool {
    result.columns.is_empty() && result.message.starts_with("返回 ")
}

fn format_elapsed(ms: u128) -> String {
    if ms < 1000 {
        format!("{ms} ms")
    } else {
        format!("{:.2} s", ms as f64 / 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{CELL_MAX_WIDTH, CELL_MIN_WIDTH, column_width, format_elapsed};

    #[test]
    fn elapsed_switches_to_seconds_after_one_thousand_ms() {
        assert_eq!(format_elapsed(0), "0 ms");
        assert_eq!(format_elapsed(999), "999 ms");
        assert_eq!(format_elapsed(1_000), "1.00 s");
        assert_eq!(format_elapsed(1_234), "1.23 s");
    }

    #[test]
    fn column_width_follows_content_and_stays_in_bounds() {
        let rows = vec![
            vec!["1".to_string(), "short".to_string()],
            vec!["2".to_string(), "a much longer value".to_string()],
        ];
        let narrow = column_width("id", &rows, 0);
        let wide = column_width("description", &rows, 1);
        assert_eq!(narrow, CELL_MIN_WIDTH);
        assert!(wide > narrow);
        assert!(wide <= CELL_MAX_WIDTH);
        assert_eq!(column_width(&"x".repeat(100), &rows, 0), CELL_MAX_WIDTH);
    }

    #[test]
    fn wide_characters_get_more_column_room() {
        let rows = vec![vec![String::new(), String::new()]];
        let ascii = column_width("lastlogin", &rows, 1);
        let cjk = column_width("最后登录时间", &rows, 0);
        assert!(cjk > ascii, "ascii={ascii} cjk={cjk}");
        assert_eq!(cjk, 116.0);
    }
}
