//! 编辑器区域里的数据库工作页：结构树、数据表格和 SQL 查询。

use std::collections::{BTreeMap, HashSet};

use ely_gpui_component::{
    buttons::{Button, ButtonVariant},
    forms::{Input, TextInput},
    primitives::{Icon, IconName},
    theme::{ActiveTheme, ControlSize, IconSize, Radius, TextSize},
};
use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, IntoElement, ParentElement, Render,
    SharedString, Styled, Window, div, prelude::*, px,
};

use crate::database::{
    DatabaseConnection, DatabaseEvent, DatabaseEvents, DatabaseSession, DbQueryResult, DbTable,
    DbTableData, spawn,
};

/// 数据库工作页内部的两个视图。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DatabaseTab {
    Data,
    Sql,
}

/// 连接阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinkState {
    Connecting,
    Ready,
    Error,
}

/// 一个数据库连接对应的编辑器标签页。
pub struct DatabaseView {
    connection: DatabaseConnection,
    session: Option<DatabaseSession>,
    state: LinkState,
    tables: Vec<DbTable>,
    collapsed: HashSet<String>,
    selected_table: Option<DbTable>,
    data: Option<DbTableData>,
    selected_row: Option<usize>,
    selected_cell: Option<usize>,
    edit_input: Entity<TextInput>,
    query_input: Entity<TextInput>,
    query_result: Option<DbQueryResult>,
    tab: DatabaseTab,
    message: Option<(SharedString, bool)>,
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
                .multi_line(6, 12)
                .placeholder("SELECT * FROM table_name")
                .label("SQL 查询")
        });
        let mut view = Self {
            connection,
            session: None,
            state: LinkState::Connecting,
            tables: Vec::new(),
            collapsed: HashSet::new(),
            selected_table: None,
            data: None,
            selected_row: None,
            selected_cell: None,
            edit_input,
            query_input,
            query_result: None,
            tab: DatabaseTab::Data,
            message: Some(("正在连接数据库…".into(), false)),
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
                    break;
                }
            }
        })
        .detach();
    }

    /// 主动断开后台连接；关闭标签页时调用。
    pub fn shutdown(&mut self) {
        if let Some(session) = self.session.take() {
            session.shutdown();
        }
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
                if self.query_result.is_none() {
                    self.message = Some(("已读取数据库结构".into(), false));
                }
                let missing = self
                    .selected_table
                    .as_ref()
                    .is_none_or(|selected| !self.tables.iter().any(|table| table == selected));
                if missing {
                    self.selected_table = self.tables.first().cloned();
                    if let (Some(table), Some(session)) = (&self.selected_table, &self.session) {
                        session.load_table(table.clone());
                    }
                }
            }
            DatabaseEvent::Table(data) => {
                self.selected_row = None;
                self.selected_cell = None;
                self.selected_table = Some(data.table.clone());
                self.data = Some(data);
                self.message = Some(("表数据已更新".into(), false));
            }
            DatabaseEvent::Query(result) => {
                self.message = Some((result.message.clone().into(), false));
                self.query_result = Some(result);
                self.tab = DatabaseTab::Sql;
                if let Some(session) = &self.session {
                    session.load_schema();
                }
            }
            DatabaseEvent::Mutated { message } => {
                self.message = Some((message.into(), false));
                self.reload_table();
            }
            DatabaseEvent::Error { context, message } => {
                if context == "连接" {
                    self.state = LinkState::Error;
                }
                self.message = Some((format!("{context}：{message}").into(), true));
            }
        }
        cx.notify();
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
        self.data = None;
        self.tab = DatabaseTab::Data;
        self.message = Some((format!("正在读取 {}", table.name).into(), false));
        if let Some(session) = &self.session {
            session.load_table(table);
        }
        cx.notify();
    }

    fn apply_cell(&mut self, cx: &mut Context<Self>) {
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
        let Some(session) = &self.session else {
            return;
        };
        session.update_cell(data.table.clone(), column.name.clone(), value, keys);
        self.message = Some(("正在更新单元格…".into(), false));
        cx.notify();
    }

    fn insert_row(&mut self, cx: &mut Context<Self>) {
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
            self.message = Some(("正在插入空行…".into(), false));
        }
        cx.notify();
    }

    fn delete_row(&mut self, cx: &mut Context<Self>) {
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
        let sql = self.query_input.read(cx).text().to_string();
        if sql.trim().is_empty() {
            self.message = Some(("SQL 不能为空".into(), true));
            cx.notify();
            return;
        }
        if let Some(session) = &self.session {
            session.execute(sql);
            self.message = Some(("正在执行 SQL…".into(), false));
        }
        cx.notify();
    }

    fn status(&self) -> (SharedString, bool) {
        match self.state {
            LinkState::Connecting => ("连接中".into(), false),
            LinkState::Ready => ("已连接".into(), false),
            LinkState::Error => ("连接失败".into(), true),
        }
    }

    fn header(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let this = cx.entity();
        let status = self.status();
        let data_tab = {
            let this = this.clone();
            Button::new("database-tab-data", "数据")
                .size(ControlSize::Sm)
                .variant(if self.tab == DatabaseTab::Data {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.tab = DatabaseTab::Data;
                        cx.notify();
                    });
                })
        };
        let sql_tab = {
            let this = this.clone();
            Button::new("database-tab-sql", "SQL")
                .size(ControlSize::Sm)
                .variant(if self.tab == DatabaseTab::Sql {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Ghost
                })
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| {
                        view.tab = DatabaseTab::Sql;
                        cx.notify();
                    });
                })
        };
        let tabs = div()
            .flex()
            .items_center()
            .gap_1()
            .child(data_tab)
            .child(sql_tab);
        let refresh = {
            let this = this.clone();
            Button::new("database-refresh", "刷新")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| {
                        if let Some(session) = &view.session {
                            session.load_schema();
                            view.reload_table();
                        }
                        view.message = Some(("正在刷新…".into(), false));
                        cx.notify();
                    });
                })
        };
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap_3()
            .h(px(46.0))
            .px_3()
            .border_b_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .child(
                Icon::new(IconName::Database)
                    .size(IconSize::Sm)
                    .color(colors.accent),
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
            .child(tabs)
            .child(refresh)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(if status.1 {
                        colors.danger
                    } else {
                        colors.fg_muted
                    })
                    .child(div().size(px(6.0)).rounded_full().bg(if status.1 {
                        colors.danger
                    } else {
                        colors.accent
                    }))
                    .child(status.0),
            )
            .into_any_element()
    }

    fn schema_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let this = cx.entity();
        let mut groups: BTreeMap<String, Vec<DbTable>> = BTreeMap::new();
        for table in &self.tables {
            groups
                .entry(table.schema_label().to_string())
                .or_default()
                .push(table.clone());
        }
        let mut rows: Vec<AnyElement> = Vec::new();
        for (schema, tables) in groups {
            let open = !self.collapsed.contains(&schema);
            let toggle = {
                let this = this.clone();
                let schema = schema.clone();
                move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
                    let _ = this.update(cx, |view, cx| {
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
                    .gap_1()
                    .px_2()
                    .py_1()
                    .cursor_pointer()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_muted)
                    .hover(|row| row.bg(colors.hover))
                    .on_click(toggle)
                    .child(
                        Icon::new(if open {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(IconSize::Sm)
                        .color(colors.fg_subtle),
                    )
                    .child(schema)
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
                            .flex()
                            .items_center()
                            .gap_2()
                            .pl_6()
                            .pr_2()
                            .py_1()
                            .rounded(theme.radius(Radius::Sm))
                            .cursor_pointer()
                            .text_size(theme.text_size(TextSize::Sm))
                            .text_color(if selected { colors.fg } else { colors.fg_muted })
                            .when(selected, |row| row.bg(colors.active))
                            .when(!selected, |row| row.hover(|row| row.bg(colors.hover)))
                            .on_click(move |_, _, cx| {
                                let table = table_for_click.clone();
                                let _ = this.update(cx, |view, cx| view.select_table(table, cx));
                            })
                            .child(
                                Icon::new(if table.is_view() {
                                    IconName::Eye
                                } else {
                                    IconName::Table
                                })
                                .size(IconSize::Sm)
                                .color(if table.is_view() {
                                    colors.fg_subtle
                                } else {
                                    colors.accent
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
            rows.push(
                div()
                    .px_3()
                    .py_2()
                    .text_size(theme.text_size(TextSize::Xs))
                    .text_color(colors.fg_subtle)
                    .child(if self.state == LinkState::Connecting {
                        "正在读取数据库结构…"
                    } else {
                        "没有表或视图"
                    })
                    .into_any_element(),
            );
        }
        div()
            .flex_none()
            .w(px(230.0))
            .h_full()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(colors.border)
            .bg(colors.surface)
            .child(
                div()
                    .flex_none()
                    .h(px(34.0))
                    .px_3()
                    .flex()
                    .items_center()
                    .text_size(theme.text_size(TextSize::Xs))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(colors.fg_subtle)
                    .child("数据库结构"),
            )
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

    fn data_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        let this = cx.entity();
        let Some(data) = &self.data else {
            return div()
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(theme.text_size(TextSize::Sm))
                .text_color(colors.fg_subtle)
                .child("从左侧选择一张表")
                .into_any_element();
        };
        let columns = data.columns.clone();
        let rows = data.rows.clone();
        let selected_row = self.selected_row;
        let selected_cell = self.selected_cell;
        let table_name = data.table.name.clone();
        let is_view = data.table.is_view();
        let truncated = data.truncated;
        let has_primary = columns.iter().any(|column| column.primary);
        let row_count = rows.len();
        let grid = {
            let this = this.clone();
            let columns_for_header = columns.clone();
            let header = div()
                .flex()
                .flex_none()
                .h(px(34.0))
                .bg(colors.sunken)
                .border_b_1()
                .border_color(colors.border)
                .children(columns_for_header.iter().map(|column| {
                    div()
                        .flex_none()
                        .w(px(170.0))
                        .h_full()
                        .flex()
                        .flex_col()
                        .justify_center()
                        .gap_0p5()
                        .px_2()
                        .border_r_1()
                        .border_color(colors.border)
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .text_size(theme.text_size(TextSize::Xs))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(colors.fg)
                                .child(column.name.clone())
                                .children(column.primary.then(|| {
                                    Icon::new(IconName::Key)
                                        .size(IconSize::Sm)
                                        .color(colors.warning)
                                })),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(9.0))
                                .text_color(colors.fg_subtle)
                                .child(column.type_name.clone()),
                        )
                }));
            let body_rows = rows.iter().enumerate().map(|(row_index, row)| {
                let highlighted = selected_row == Some(row_index);
                let cells = row.iter().enumerate().map(|(cell_index, value)| {
                    let this = this.clone();
                    let value_for_edit = value.clone();
                    let cell_selected =
                        selected_row == Some(row_index) && selected_cell == Some(cell_index);
                    div()
                        .id(SharedString::from(format!(
                            "database-cell-{row_index}-{cell_index}"
                        )))
                        .flex_none()
                        .w(px(170.0))
                        .h(px(28.0))
                        .flex()
                        .items_center()
                        .px_2()
                        .border_r_1()
                        .border_b_1()
                        .border_color(colors.border)
                        .when(cell_selected, |cell| {
                            cell.border_1().border_color(colors.focus)
                        })
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(theme.text_size(TextSize::Xs))
                        .text_color(if value == "NULL" {
                            colors.fg_subtle
                        } else {
                            colors.fg
                        })
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            let value = value_for_edit.clone();
                            let _ = this.update(cx, |view, cx| {
                                view.selected_row = Some(row_index);
                                view.selected_cell = Some(cell_index);
                                view.edit_input.update(cx, |input, cx| {
                                    input.set_text(
                                        if value == "NULL" {
                                            String::new()
                                        } else {
                                            value
                                        },
                                        cx,
                                    );
                                });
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
                    .h(px(28.0))
                    .when(highlighted, |row| row.bg(colors.active))
                    .children(cells)
                    .into_any_element()
            });
            let body = div()
                .flex()
                .flex_col()
                .min_w_full()
                .children(body_rows)
                .children((row_count == 0).then(|| {
                    div()
                        .h(px(56.0))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(theme.text_size(TextSize::Xs))
                        .text_color(colors.fg_subtle)
                        .child("没有记录")
                }))
                .into_any_element();
            div()
                .id("database-data-grid")
                .flex_1()
                .min_h_0()
                .overflow_scroll()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .min_w_full()
                        .child(header)
                        .child(body),
                )
                .into_any_element()
        };
        let actions = {
            let this_refresh = this.clone();
            let this_insert = this.clone();
            let this_delete = this.clone();
            let refresh = Button::new("database-table-refresh", "刷新")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .on_click(move |_, _, cx| {
                    let _ = this_refresh.update(cx, |view, cx| {
                        view.reload_table();
                        cx.notify();
                    });
                });
            let insert = Button::new("database-table-insert", "新增行")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Secondary)
                .disabled(is_view)
                .on_click(move |_, _, cx| {
                    let _ = this_insert.update(cx, |view, cx| view.insert_row(cx));
                });
            let delete = Button::new("database-table-delete", "删除行")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Ghost)
                .disabled(is_view || !has_primary || selected_row.is_none())
                .on_click(move |_, _, cx| {
                    let _ = this_delete.update(cx, |view, cx| view.delete_row(cx));
                });
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(refresh)
                .child(insert)
                .child(delete)
        };
        let editor = selected_cell.and_then(|cell| {
            let column = columns.get(cell)?;
            let this = this.clone();
            let apply = Button::new("database-cell-apply", "应用")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| view.apply_cell(cx));
                });
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_none()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child(format!("编辑 {}", column.name)),
                    )
                    .child(div().flex_1().min_w_0().child(Input::new(&self.edit_input)))
                    .child(apply)
                    .into_any_element(),
            )
        });
        let notice = self.message.as_ref().map(|(text, error)| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .text_size(theme.text_size(TextSize::Xs))
                .text_color(if *error {
                    colors.danger
                } else {
                    colors.fg_subtle
                })
                .child(text.clone())
        });
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(40.0))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_size(theme.text_size(TextSize::Sm))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(table_name),
                    )
                    .children(is_view.then(|| {
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.fg_subtle)
                            .child("视图")
                    }))
                    .children(truncated.then(|| {
                        div()
                            .text_size(theme.text_size(TextSize::Xs))
                            .text_color(colors.warning)
                            .child(format!("仅显示前 {row_count} 行"))
                    }))
                    .child(div().flex_1())
                    .child(actions),
            )
            .child(grid)
            .children(editor)
            .children(notice)
            .into_any_element()
    }

    fn result_table(
        &self,
        columns: &[String],
        rows: &[Vec<String>],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme();
        let colors = theme.colors.clone();
        if columns.is_empty() {
            return div()
                .flex()
                .items_center()
                .justify_center()
                .flex_1()
                .text_size(theme.text_size(TextSize::Xs))
                .text_color(colors.fg_subtle)
                .child("没有结果集")
                .into_any_element();
        }
        let header = div()
            .flex()
            .flex_none()
            .h(px(30.0))
            .bg(colors.sunken)
            .border_b_1()
            .border_color(colors.border)
            .children(columns.iter().map(|column| {
                div()
                    .flex_none()
                    .w(px(170.0))
                    .h_full()
                    .flex()
                    .items_center()
                    .px_2()
                    .border_r_1()
                    .border_color(colors.border)
                    .text_size(theme.text_size(TextSize::Xs))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(column.clone())
            }));
        let rows = rows.iter().map(|row| {
            div()
                .flex()
                .flex_none()
                .h(px(26.0))
                .children(row.iter().map(|value| {
                    div()
                        .flex_none()
                        .w(px(170.0))
                        .h_full()
                        .flex()
                        .items_center()
                        .px_2()
                        .border_r_1()
                        .border_b_1()
                        .border_color(colors.border)
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis()
                        .text_size(theme.text_size(TextSize::Xs))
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
        });
        div()
            .id("database-query-result")
            .flex_1()
            .min_h_0()
            .overflow_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_full()
                    .child(header)
                    .children(rows),
            )
            .into_any_element()
    }

    fn sql_panel(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let colors = cx.theme().colors.clone();
        let text_xs = cx.theme().text_size(TextSize::Xs);
        let text_sm = cx.theme().text_size(TextSize::Sm);
        let this = cx.entity();
        let run = {
            let this = this.clone();
            Button::new("database-run-sql", "运行")
                .size(ControlSize::Sm)
                .variant(ButtonVariant::Primary)
                .on_click(move |_, _, cx| {
                    let _ = this.update(cx, |view, cx| view.run_query(cx));
                })
        };
        let result = if let Some(result) = &self.query_result {
            let columns = result.columns.clone();
            let rows = result.rows.clone();
            self.result_table(&columns, &rows, cx)
        } else {
            div()
                .flex()
                .items_center()
                .justify_center()
                .flex_1()
                .text_size(text_xs)
                .text_color(colors.fg_subtle)
                .child("运行 SQL 后在这里查看结果")
                .into_any_element()
        };
        let notice = self.message.as_ref().map(|(text, error)| {
            div()
                .flex_none()
                .px_3()
                .py_1()
                .text_size(text_xs)
                .text_color(if *error {
                    colors.danger
                } else {
                    colors.fg_subtle
                })
                .child(text.clone())
        });
        div()
            .flex()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .h(px(40.0))
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .text_size(text_sm)
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child("SQL"),
                    )
                    .child(div().flex_1())
                    .child(run),
            )
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_2()
                    .h(px(126.0))
                    .child(Input::new(&self.query_input)),
            )
            .child(
                div()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .text_size(text_xs)
                    .text_color(colors.fg_subtle)
                    .child("仅执行当前输入的 SQL；写操作请确认 WHERE 条件。"),
            )
            .children(notice)
            .child(div().flex_1().min_h_0().flex().child(result))
            .into_any_element()
    }
}

impl Render for DatabaseView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors.clone();
        let content = match self.tab {
            DatabaseTab::Data => self.data_panel(cx),
            DatabaseTab::Sql => self.sql_panel(cx),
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
                    .child(self.schema_panel(cx))
                    .child(content),
            )
    }
}
