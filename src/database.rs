//! SQL 数据库连接与后台执行。
//!
//! SQLite、PostgreSQL 和 MySQL/MariaDB 使用 SQLx 的运行时驱动；
//! 其他 SQL 数据库通过系统 ODBC 驱动接入。密码只存在内存中，不写入设置文件。

use std::{sync::Once, thread, time::Duration};

use async_channel::{Receiver, Sender};
use odbc_api::{
    Connection as OdbcConnection, ConnectionOptions, Cursor, Environment, ResultSetMetadata,
    buffers::TextRowSet, parameter::VarCharArray,
};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use sqlx::{AnyConnection, AssertSqlSafe, Column, Connection as _, Row, ValueRef, any::AnyRow};

/// 单次数据库操作的最长等待时间。
const OPERATION_TIMEOUT: Duration = Duration::from_secs(60);
/// 数据表格一次最多显示的记录数。
const TABLE_ROWS: usize = 200;
/// ODBC 每批读取的记录数。
const ODBC_BATCH: usize = 256;

static INSTALL_SQLX_DRIVERS: Once = Once::new();

/// 当前支持的数据库驱动。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DatabaseEngine {
    /// 本地 SQLite 单文件。
    #[default]
    Sqlite,
    /// PostgreSQL。
    Postgres,
    /// MySQL / MariaDB。
    MySql,
    /// 由系统 ODBC 驱动支持的其他 SQL 数据库。
    Odbc,
}

impl DatabaseEngine {
    /// 设置下拉顺序。
    pub const ALL: [Self; 4] = [Self::Sqlite, Self::Postgres, Self::MySql, Self::Odbc];

    /// 稳定 key。
    pub fn key(self) -> &'static str {
        match self {
            Self::Sqlite => "sqlite",
            Self::Postgres => "postgres",
            Self::MySql => "mysql",
            Self::Odbc => "odbc",
        }
    }

    /// 界面名称。
    pub fn label(self) -> &'static str {
        match self {
            Self::Sqlite => "SQLite 文件",
            Self::Postgres => "PostgreSQL",
            Self::MySql => "MySQL / MariaDB",
            Self::Odbc => "ODBC（其他 SQL）",
        }
    }

    /// 默认端口。
    pub fn default_port(self) -> u16 {
        match self {
            Self::Sqlite => 0,
            Self::Postgres => 5432,
            Self::MySql => 3306,
            Self::Odbc => 0,
        }
    }

    /// 是否为单文件数据库。
    pub fn is_file(self) -> bool {
        self == Self::Sqlite
    }
}

/// 保存在设置中的数据库连接元数据；不包含密码。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DatabaseConnection {
    /// 稳定 id。
    pub id: String,
    /// 显示名称。
    pub name: String,
    /// 数据库类型。
    pub engine: DatabaseEngine,
    /// 服务器地址；SQLite 不使用。
    pub host: String,
    /// 端口；SQLite 不使用。
    pub port: u16,
    /// 数据库名；ODBC 连接字符串可自行包含。
    pub database: String,
    /// 用户名。
    pub username: String,
    /// SQLite 文件路径。
    pub file_path: String,
    /// ODBC 连接字符串，不保存密码。
    pub odbc_dsn: String,
}

impl DatabaseConnection {
    /// 新建记录 id。
    pub fn new_id() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let suffix = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("database-{now:x}-{suffix}")
    }

    /// 修正手改设置中的空值。
    pub fn normalize(&mut self) {
        self.id = self.id.trim().to_string();
        self.name = self.name.trim().to_string();
        self.host = self.host.trim().to_string();
        self.database = self.database.trim().to_string();
        self.username = self.username.trim().to_string();
        self.file_path = self.file_path.trim().to_string();
        self.odbc_dsn = self.odbc_dsn.trim().to_string();
        if self.name.is_empty() {
            self.name = self.engine.label().to_string();
        }
        if self.id.is_empty() {
            self.id = Self::new_id();
        }
        if self.port == 0 {
            self.port = self.engine.default_port();
        }
    }

    /// 连接标题右侧的简短地址。
    pub fn endpoint(&self) -> String {
        match self.engine {
            DatabaseEngine::Sqlite => self.file_path.clone(),
            DatabaseEngine::Odbc => "ODBC".to_string(),
            _ => {
                let database = if self.database.is_empty() {
                    String::new()
                } else {
                    format!("/{}", self.database)
                };
                format!("{}:{}{database}", self.host, self.port)
            }
        }
    }

    /// SQLx 连接 URL；ODBC 不使用。
    fn sqlx_url(&self, secret: &str) -> String {
        match self.engine {
            DatabaseEngine::Sqlite => format!(
                "sqlite:{}?mode=rwc",
                utf8_percent_encode(&self.file_path.replace('\\', "/"), NON_ALPHANUMERIC)
            ),
            DatabaseEngine::Postgres => format!(
                "postgres://{}:{}@{}:{}/{}",
                utf8_percent_encode(&self.username, NON_ALPHANUMERIC),
                utf8_percent_encode(secret, NON_ALPHANUMERIC),
                self.host,
                self.port,
                utf8_percent_encode(&self.database, NON_ALPHANUMERIC)
            ),
            DatabaseEngine::MySql => format!(
                "mysql://{}:{}@{}:{}/{}",
                utf8_percent_encode(&self.username, NON_ALPHANUMERIC),
                utf8_percent_encode(secret, NON_ALPHANUMERIC),
                self.host,
                self.port,
                utf8_percent_encode(&self.database, NON_ALPHANUMERIC)
            ),
            DatabaseEngine::Odbc => String::new(),
        }
    }

    /// ODBC 连接字符串；密码只在连接时追加。
    fn odbc_connection_string(&self, secret: &str) -> String {
        let mut value = self.odbc_dsn.trim().to_string();
        if !secret.is_empty()
            && !value.to_ascii_lowercase().contains("pwd=")
            && !value.to_ascii_lowercase().contains("password=")
        {
            if !value.is_empty() && !value.ends_with(';') {
                value.push(';');
            }
            let escaped = secret.replace('}', "}}");
            value.push_str(&format!("PWD={{{escaped}}};"));
        }
        value
    }
}

/// 数据库中的表或视图。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbTable {
    /// catalog；SQLite 为空。
    pub catalog: String,
    /// schema；SQLite 为空。
    pub schema: String,
    /// 表名。
    pub name: String,
    /// TABLE 或 VIEW。
    pub kind: String,
}

impl DbTable {
    /// 界面分组名。
    pub fn schema_label(&self) -> &str {
        if self.schema.is_empty() {
            "默认"
        } else {
            &self.schema
        }
    }

    /// 是否为视图。
    pub fn is_view(&self) -> bool {
        self.kind.eq_ignore_ascii_case("VIEW")
    }
}

/// 表或查询返回的列。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbColumn {
    /// 列名。
    pub name: String,
    /// 数据库类型名。
    pub type_name: String,
    /// 是否允许 NULL。
    pub nullable: bool,
    /// 是否主键。
    pub primary: bool,
}

/// 后台返回的表格数据。
#[derive(Clone, Debug)]
pub struct DbTableData {
    /// 表格引用。
    pub table: DbTable,
    /// 列定义。
    pub columns: Vec<DbColumn>,
    /// 行数据，按列顺序排列。
    pub rows: Vec<Vec<String>>,
    /// 是否超过展示上限。
    pub truncated: bool,
}

/// SQL 查询或写入结果。
#[derive(Clone, Debug)]
pub struct DbQueryResult {
    /// 结果列；无结果集时为空。
    pub columns: Vec<String>,
    /// 结果行。
    pub rows: Vec<Vec<String>>,
    /// 状态说明。
    pub message: String,
}

/// 后台请求。
#[derive(Debug)]
enum DatabaseRequest {
    LoadSchema,
    LoadTable(DbTable),
    Execute(String),
    UpdateCell {
        table: DbTable,
        column: String,
        value: String,
        keys: Vec<(String, String)>,
    },
    InsertRow(DbTable),
    DeleteRow {
        table: DbTable,
        keys: Vec<(String, String)>,
    },
    Shutdown,
}

/// 后台事件。
#[derive(Debug)]
pub enum DatabaseEvent {
    /// 正在连接。
    Connecting,
    /// 已连接。
    Connected { description: String },
    /// 数据库结构。
    Schema { tables: Vec<DbTable> },
    /// 表数据。
    Table(DbTableData),
    /// SQL 执行结果。
    Query(DbQueryResult),
    /// 写入成功。
    Mutated { message: String },
    /// 操作错误。
    Error { context: String, message: String },
}

/// 后台连接句柄。
#[derive(Clone)]
pub struct DatabaseSession {
    requests: Sender<DatabaseRequest>,
}

impl DatabaseSession {
    /// 读取数据库结构。
    pub fn load_schema(&self) {
        let _ = self.requests.try_send(DatabaseRequest::LoadSchema);
    }

    /// 读取表数据。
    pub fn load_table(&self, table: DbTable) {
        let _ = self.requests.try_send(DatabaseRequest::LoadTable(table));
    }

    /// 执行一段 SQL。
    pub fn execute(&self, sql: String) {
        let _ = self.requests.try_send(DatabaseRequest::Execute(sql));
    }

    /// 更新单元格。
    pub fn update_cell(
        &self,
        table: DbTable,
        column: String,
        value: String,
        keys: Vec<(String, String)>,
    ) {
        let _ = self.requests.try_send(DatabaseRequest::UpdateCell {
            table,
            column,
            value,
            keys,
        });
    }

    /// 插入一行默认数据。
    pub fn insert_row(&self, table: DbTable) {
        let _ = self.requests.try_send(DatabaseRequest::InsertRow(table));
    }

    /// 删除一行。
    pub fn delete_row(&self, table: DbTable, keys: Vec<(String, String)>) {
        let _ = self
            .requests
            .try_send(DatabaseRequest::DeleteRow { table, keys });
    }

    /// 请求后台关闭。
    pub fn shutdown(&self) {
        let _ = self.requests.try_send(DatabaseRequest::Shutdown);
    }
}

/// 数据库事件流。
pub struct DatabaseEvents {
    receiver: Receiver<DatabaseEvent>,
}

impl DatabaseEvents {
    /// 等待下一条事件。
    pub async fn recv(&self) -> Option<DatabaseEvent> {
        self.receiver.recv().await.ok()
    }
}

/// 启动数据库后台线程；连接成功后由事件通知界面。
pub fn spawn(
    connection: DatabaseConnection,
    secret: String,
) -> Result<(DatabaseSession, DatabaseEvents), String> {
    let (request_tx, request_rx) = async_channel::unbounded();
    let (event_tx, event_rx) = async_channel::unbounded();
    let odbc = connection.engine == DatabaseEngine::Odbc;
    thread::Builder::new()
        .name("polariscode-database".to_string())
        .spawn(move || {
            if odbc {
                run_odbc_worker(connection, secret, request_rx, event_tx);
            } else {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        log::error!("数据库：Tokio 运行时启动失败：{error}");
                        return;
                    }
                };
                runtime.block_on(run_sqlx_worker(connection, secret, request_rx, event_tx));
            }
        })
        .map_err(|error| format!("无法启动数据库后台线程：{error}"))?;
    Ok((
        DatabaseSession {
            requests: request_tx,
        },
        DatabaseEvents { receiver: event_rx },
    ))
}

async fn run_sqlx_worker(
    connection: DatabaseConnection,
    secret: String,
    requests: Receiver<DatabaseRequest>,
    events: Sender<DatabaseEvent>,
) {
    let _ = events.send(DatabaseEvent::Connecting).await;
    INSTALL_SQLX_DRIVERS.call_once(sqlx::any::install_default_drivers);
    let url = connection.sqlx_url(&secret);
    let mut conn = match AnyConnection::connect(&url).await {
        Ok(conn) => conn,
        Err(error) => {
            let _ = events
                .send(DatabaseEvent::Error {
                    context: "连接".to_string(),
                    message: format!("{}：{error}", connection.endpoint()),
                })
                .await;
            return;
        }
    };
    let _ = events
        .send(DatabaseEvent::Connected {
            description: format!("{} · {}", connection.engine.label(), connection.endpoint()),
        })
        .await;
    while let Ok(request) = requests.recv().await {
        match request {
            DatabaseRequest::LoadSchema => match load_schema_sqlx(&mut conn, &connection).await {
                Ok(tables) => {
                    let _ = events.send(DatabaseEvent::Schema { tables }).await;
                }
                Err(error) => send_error(&events, "读取数据库结构", error).await,
            },
            DatabaseRequest::LoadTable(table) => {
                match load_table_sqlx(&mut conn, &connection, table.clone()).await {
                    Ok(data) => {
                        let _ = events.send(DatabaseEvent::Table(data)).await;
                    }
                    Err(error) => send_error(&events, "读取表", error).await,
                }
            }
            DatabaseRequest::Execute(sql) => match execute_sqlx(&mut conn, &sql).await {
                Ok(result) => {
                    let _ = events.send(DatabaseEvent::Query(result)).await;
                }
                Err(error) => send_error(&events, "执行 SQL", error).await,
            },
            DatabaseRequest::UpdateCell {
                table,
                column,
                value,
                keys,
            } => {
                match update_row_sqlx(&mut conn, &connection, &table, &column, &value, &keys).await
                {
                    Ok(affected) => {
                        let _ = events
                            .send(DatabaseEvent::Mutated {
                                message: format!("已更新 {affected} 行"),
                            })
                            .await;
                    }
                    Err(error) => send_error(&events, "更新单元格", error).await,
                }
            }
            DatabaseRequest::InsertRow(table) => {
                match insert_row_sqlx(&mut conn, &connection, &table).await {
                    Ok(affected) => {
                        let _ = events
                            .send(DatabaseEvent::Mutated {
                                message: format!("已插入 {affected} 行"),
                            })
                            .await;
                    }
                    Err(error) => send_error(&events, "插入行", error).await,
                }
            }
            DatabaseRequest::DeleteRow { table, keys } => {
                match delete_row_sqlx(&mut conn, &connection, &table, &keys).await {
                    Ok(affected) => {
                        let _ = events
                            .send(DatabaseEvent::Mutated {
                                message: format!("已删除 {affected} 行"),
                            })
                            .await;
                    }
                    Err(error) => send_error(&events, "删除行", error).await,
                }
            }
            DatabaseRequest::Shutdown => return,
        }
    }
}

fn run_odbc_worker(
    connection: DatabaseConnection,
    secret: String,
    requests: Receiver<DatabaseRequest>,
    events: Sender<DatabaseEvent>,
) {
    let _ = events.send_blocking(DatabaseEvent::Connecting);
    let environment = match Environment::new() {
        Ok(value) => value,
        Err(error) => {
            send_error_blocking(&events, "创建 ODBC 环境", error.to_string());
            return;
        }
    };
    let connection_string = connection.odbc_connection_string(&secret);
    let conn = match environment
        .connect_with_connection_string(&connection_string, ConnectionOptions::default())
    {
        Ok(value) => value,
        Err(error) => {
            send_error_blocking(
                &events,
                "连接",
                format!("{}：{error}", connection.endpoint()),
            );
            return;
        }
    };
    let _ = events.send_blocking(DatabaseEvent::Connected {
        description: format!("{} · ODBC", connection.engine.label()),
    });
    while let Ok(request) = requests.recv_blocking() {
        match request {
            DatabaseRequest::LoadSchema => match load_schema_odbc(&conn) {
                Ok(tables) => {
                    let _ = events.send_blocking(DatabaseEvent::Schema { tables });
                }
                Err(error) => send_error_blocking(&events, "读取数据库结构", error),
            },
            DatabaseRequest::LoadTable(table) => match load_table_odbc(&conn, &table) {
                Ok(data) => {
                    let _ = events.send_blocking(DatabaseEvent::Table(data));
                }
                Err(error) => send_error_blocking(&events, "读取表", error),
            },
            DatabaseRequest::Execute(sql) => match execute_odbc(&conn, &sql) {
                Ok(result) => {
                    let _ = events.send_blocking(DatabaseEvent::Query(result));
                }
                Err(error) => send_error_blocking(&events, "执行 SQL", error),
            },
            DatabaseRequest::UpdateCell {
                table,
                column,
                value,
                keys,
            } => match update_row_odbc(&conn, &table, &column, &value, &keys) {
                Ok(()) => {
                    let _ = events.send_blocking(DatabaseEvent::Mutated {
                        message: "已更新单元格".to_string(),
                    });
                }
                Err(error) => send_error_blocking(&events, "更新单元格", error),
            },
            DatabaseRequest::InsertRow(table) => match insert_row_odbc(&conn, &table) {
                Ok(()) => {
                    let _ = events.send_blocking(DatabaseEvent::Mutated {
                        message: "已插入一行".to_string(),
                    });
                }
                Err(error) => send_error_blocking(&events, "插入行", error),
            },
            DatabaseRequest::DeleteRow { table, keys } => {
                match delete_row_odbc(&conn, &table, &keys) {
                    Ok(()) => {
                        let _ = events.send_blocking(DatabaseEvent::Mutated {
                            message: "已删除一行".to_string(),
                        });
                    }
                    Err(error) => send_error_blocking(&events, "删除行", error),
                }
            }
            DatabaseRequest::Shutdown => return,
        }
    }
}

async fn send_error(events: &Sender<DatabaseEvent>, context: impl Into<String>, message: String) {
    let _ = events
        .send(DatabaseEvent::Error {
            context: context.into(),
            message,
        })
        .await;
}

fn send_error_blocking(
    events: &Sender<DatabaseEvent>,
    context: impl Into<String>,
    message: String,
) {
    let _ = events.send_blocking(DatabaseEvent::Error {
        context: context.into(),
        message,
    });
}

// ---------------------------------------------------------------------------
// SQLx: SQLite / PostgreSQL / MySQL
// ---------------------------------------------------------------------------

async fn load_schema_sqlx(
    conn: &mut AnyConnection,
    connection: &DatabaseConnection,
) -> Result<Vec<DbTable>, String> {
    let sql = match connection.engine {
        DatabaseEngine::Sqlite => {
            "SELECT name, type FROM sqlite_master WHERE type IN ('table','view') \
             AND name NOT LIKE 'sqlite_%' ORDER BY name"
        }
        DatabaseEngine::Postgres => {
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema NOT IN ('pg_catalog','information_schema') \
             ORDER BY table_schema, table_name"
        }
        DatabaseEngine::MySql => {
            "SELECT table_schema, table_name, table_type FROM information_schema.tables \
             WHERE table_schema = DATABASE() ORDER BY table_name"
        }
        DatabaseEngine::Odbc => return Err("ODBC 不使用 SQLx".to_string()),
    };
    let rows = fetch_sqlx(conn, sql).await?;
    let mut tables = Vec::new();
    for row in rows {
        let values = any_row_strings(&row);
        match connection.engine {
            DatabaseEngine::Sqlite => {
                if values.len() >= 2 {
                    tables.push(DbTable {
                        catalog: String::new(),
                        schema: String::new(),
                        name: values[0].clone(),
                        kind: values[1].clone(),
                    });
                }
            }
            _ => {
                if values.len() >= 3 {
                    tables.push(DbTable {
                        catalog: String::new(),
                        schema: values[0].clone(),
                        name: values[1].clone(),
                        kind: values[2].clone(),
                    });
                }
            }
        }
    }
    Ok(tables)
}

async fn load_table_sqlx(
    conn: &mut AnyConnection,
    connection: &DatabaseConnection,
    table: DbTable,
) -> Result<DbTableData, String> {
    let columns = load_columns_sqlx(conn, &table).await?;
    let qualified = qualified(&table, connection.engine);
    // 将列值转成文本再取回，避免 SQLx 通用驱动的窄类型集合挡住日期、decimal、JSON 等列。
    let projection = if columns.is_empty() {
        "*".to_string()
    } else {
        columns
            .iter()
            .map(|column| match connection.engine {
                DatabaseEngine::Sqlite => format!(
                    "CAST({} AS TEXT) AS {}",
                    quote_ident(&column.name, connection.engine),
                    quote_ident(&column.name, connection.engine)
                ),
                DatabaseEngine::Postgres => format!(
                    "{}::text AS {}",
                    quote_ident(&column.name, connection.engine),
                    quote_ident(&column.name, connection.engine)
                ),
                DatabaseEngine::MySql => format!(
                    "CAST({} AS CHAR) AS {}",
                    quote_ident(&column.name, connection.engine),
                    quote_ident(&column.name, connection.engine)
                ),
                DatabaseEngine::Odbc => quote_ident(&column.name, connection.engine),
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let sql = format!(
        "SELECT {projection} FROM {qualified} LIMIT {}",
        TABLE_ROWS + 1
    );
    let rows = fetch_sqlx(conn, &sql).await?;
    let mut data = Vec::with_capacity(rows.len().min(TABLE_ROWS));
    for row in rows.iter().take(TABLE_ROWS) {
        data.push(any_row_strings(row));
    }
    Ok(DbTableData {
        table,
        columns,
        rows: data,
        truncated: rows.len() > TABLE_ROWS,
    })
}

async fn load_columns_sqlx(
    conn: &mut AnyConnection,
    table: &DbTable,
) -> Result<Vec<DbColumn>, String> {
    // 每个 SQL 驱动使用自己的 information_schema/PRAGMA 查询。
    let (columns_sql, pk_sql) = if table.schema.is_empty() && table.catalog.is_empty() {
        (
            format!(
                "PRAGMA table_info({})",
                quote_ident(&table.name, DatabaseEngine::Sqlite)
            ),
            None,
        )
    } else {
        // 通过调用方传入的 engine 区分；这里由表引用无法得知，使用 SQLx 后端名称。
        let backend = conn.backend_name().to_ascii_lowercase();
        if backend.contains("postgres") {
            (
                format!(
                    "SELECT column_name, data_type, is_nullable FROM information_schema.columns \
                     WHERE table_schema = {} AND table_name = {} ORDER BY ordinal_position",
                    sql_string(&table.schema),
                    sql_string(&table.name)
                ),
                Some(format!(
                    "SELECT kcu.column_name FROM information_schema.table_constraints tc \
                     JOIN information_schema.key_column_usage kcu \
                     ON tc.constraint_name = kcu.constraint_name \
                     AND tc.table_schema = kcu.table_schema AND tc.table_name = kcu.table_name \
                     WHERE tc.constraint_type = 'PRIMARY KEY' AND tc.table_schema = {} \
                     AND tc.table_name = {} ORDER BY kcu.ordinal_position",
                    sql_string(&table.schema),
                    sql_string(&table.name)
                )),
            )
        } else {
            (
                format!(
                    "SELECT column_name, column_type, is_nullable FROM information_schema.columns \
                     WHERE table_schema = {} AND table_name = {} ORDER BY ordinal_position",
                    sql_string(&table.schema),
                    sql_string(&table.name)
                ),
                Some(format!(
                    "SELECT column_name FROM information_schema.key_column_usage \
                     WHERE table_schema = {} AND table_name = {} AND constraint_name = 'PRIMARY' \
                     ORDER BY ordinal_position",
                    sql_string(&table.schema),
                    sql_string(&table.name)
                )),
            )
        }
    };
    let rows = fetch_sqlx(conn, &columns_sql).await?;
    let primary = if let Some(sql) = pk_sql {
        fetch_sqlx(conn, &sql)
            .await?
            .iter()
            .map(|row| any_row_text(row, 0))
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let mut columns = Vec::new();
    if table.schema.is_empty() && table.catalog.is_empty() {
        for row in rows {
            let name = any_row_text(&row, 1);
            if name.is_empty() {
                continue;
            }
            let type_name = any_row_text(&row, 2);
            let notnull = any_row_text(&row, 3) == "1";
            let pk = any_row_text(&row, 5) != "0";
            columns.push(DbColumn {
                name,
                type_name,
                nullable: !notnull,
                primary: pk,
            });
        }
    } else {
        for row in rows {
            let name = any_row_text(&row, 0);
            if name.is_empty() {
                continue;
            }
            columns.push(DbColumn {
                name: name.clone(),
                type_name: any_row_text(&row, 1),
                nullable: any_row_text(&row, 2).eq_ignore_ascii_case("YES"),
                primary: primary.iter().any(|pk| pk == &name),
            });
        }
    }
    Ok(columns)
}

async fn execute_sqlx(conn: &mut AnyConnection, sql: &str) -> Result<DbQueryResult, String> {
    if is_query(sql) {
        let rows = fetch_sqlx(conn, sql).await?;
        let (columns, rows) = rows_to_strings(&rows);
        Ok(DbQueryResult {
            message: format!("返回 {} 行", rows.len()),
            columns,
            rows,
        })
    } else {
        let result = sqlx::query(AssertSqlSafe(sql))
            .execute(&mut *conn)
            .await
            .map_err(|error| error.to_string())?;
        Ok(DbQueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
            message: format!("执行成功，影响 {} 行", result.rows_affected()),
        })
    }
}

async fn update_row_sqlx(
    conn: &mut AnyConnection,
    connection: &DatabaseConnection,
    table: &DbTable,
    column: &str,
    value: &str,
    keys: &[(String, String)],
) -> Result<u64, String> {
    let sql = update_sql(connection.engine, table, column, value, keys)?;
    let result = sqlx::query(AssertSqlSafe(sql.clone()))
        .execute(&mut *conn)
        .await
        .map_err(|error| error.to_string())?;
    Ok(result.rows_affected())
}

async fn insert_row_sqlx(
    conn: &mut AnyConnection,
    connection: &DatabaseConnection,
    table: &DbTable,
) -> Result<u64, String> {
    let sql = insert_sql(connection.engine, table);
    let result = sqlx::query(AssertSqlSafe(sql.clone()))
        .execute(&mut *conn)
        .await
        .map_err(|error| error.to_string())?;
    Ok(result.rows_affected())
}

async fn delete_row_sqlx(
    conn: &mut AnyConnection,
    connection: &DatabaseConnection,
    table: &DbTable,
    keys: &[(String, String)],
) -> Result<u64, String> {
    let sql = delete_sql(connection.engine, table, keys)?;
    let result = sqlx::query(AssertSqlSafe(sql.clone()))
        .execute(&mut *conn)
        .await
        .map_err(|error| error.to_string())?;
    Ok(result.rows_affected())
}

async fn fetch_sqlx(conn: &mut AnyConnection, sql: &str) -> Result<Vec<AnyRow>, String> {
    sqlx::query(AssertSqlSafe(sql.to_owned()))
        .fetch_all(&mut *conn)
        .await
        .map_err(|error| error.to_string())
}

fn rows_to_strings(rows: &[AnyRow]) -> (Vec<String>, Vec<Vec<String>>) {
    let columns = rows
        .first()
        .map(|row| {
            row.columns()
                .iter()
                .map(|column| column.name().to_string())
                .collect()
        })
        .unwrap_or_default();
    let rows = rows.iter().map(any_row_strings).collect();
    (columns, rows)
}

fn any_row_strings(row: &AnyRow) -> Vec<String> {
    row.columns()
        .iter()
        .enumerate()
        .map(|(index, _)| any_row_text(row, index))
        .collect()
}

fn any_row_text(row: &AnyRow, index: usize) -> String {
    let Ok(raw) = row.try_get_raw(index) else {
        return String::new();
    };
    if raw.is_null() {
        return "NULL".to_string();
    }
    // SQLite 的动态列类型不一定与列元数据一致；按值尝试解码，避免把整数显示成错误。
    if let Ok(value) = row.try_get::<i64, _>(index) {
        return value.to_string();
    }
    if let Ok(value) = row.try_get::<f64, _>(index) {
        return value.to_string();
    }
    if let Ok(value) = row.try_get::<bool, _>(index) {
        return value.to_string();
    }
    if let Ok(value) = row.try_get::<String, _>(index) {
        return value;
    }
    if let Ok(value) = row.try_get::<Vec<u8>, _>(index) {
        return format!("<{} 字节>", value.len());
    }
    "<无法显示>".to_string()
}

// ---------------------------------------------------------------------------
// ODBC: 任意系统 SQL 驱动
// ---------------------------------------------------------------------------

fn load_schema_odbc(conn: &OdbcConnection<'_>) -> Result<Vec<DbTable>, String> {
    let mut tables = Vec::new();
    let rows = conn
        .tables("", "", "", "")
        .map_err(|error| error.to_string())?;
    for row in rows {
        let row = row.map_err(|error| error.to_string())?;
        let name = odbc_text(&row.table);
        if name.is_empty() {
            continue;
        }
        let kind = odbc_text(&row.table_type);
        if !kind.eq_ignore_ascii_case("TABLE") && !kind.eq_ignore_ascii_case("VIEW") {
            continue;
        }
        tables.push(DbTable {
            catalog: odbc_text(&row.catalog),
            schema: odbc_text(&row.schema),
            name,
            kind,
        });
    }
    tables.sort_by(|left, right| {
        left.schema
            .cmp(&right.schema)
            .then_with(|| left.name.cmp(&right.name))
    });
    Ok(tables)
}

fn load_table_odbc(conn: &OdbcConnection<'_>, table: &DbTable) -> Result<DbTableData, String> {
    let mut columns = Vec::new();
    let column_rows = conn
        .columns(&table.catalog, &table.schema, &table.name, "")
        .map_err(|error| error.to_string())?;
    for row in column_rows {
        let row = row.map_err(|error| error.to_string())?;
        let name = odbc_text(&row.column_name);
        if name.is_empty() {
            continue;
        }
        columns.push(DbColumn {
            name,
            type_name: odbc_text(&row.type_name),
            nullable: odbc_text(&row.is_nullable).eq_ignore_ascii_case("YES"),
            primary: false,
        });
    }
    let mut primary = Vec::new();
    if let Ok(keys) = conn.primary_keys(
        (!table.catalog.is_empty()).then_some(table.catalog.as_str()),
        (!table.schema.is_empty()).then_some(table.schema.as_str()),
        &table.name,
    ) {
        for row in keys {
            let row = row.map_err(|error| error.to_string())?;
            let name = odbc_text(&row.column);
            if !name.is_empty() {
                primary.push(name);
            }
        }
    }
    for column in &mut columns {
        column.primary = primary.iter().any(|name| name == &column.name);
    }
    let sql = format!(
        "SELECT * FROM {}",
        qualified_odbc(conn, table).unwrap_or_else(|| quote_odbc(&table.name, conn))
    );
    let mut columns_out = columns.iter().map(|column| column.name.clone()).collect();
    let (fetched_columns, rows, truncated) = query_odbc_rows(conn, &sql, TABLE_ROWS)?;
    if !fetched_columns.is_empty() {
        columns_out = fetched_columns;
    }
    Ok(DbTableData {
        table: table.clone(),
        columns,
        rows,
        truncated,
    })
    .map(|mut data| {
        data.columns = columns_out
            .into_iter()
            .enumerate()
            .map(|(index, name)| {
                data.columns.get(index).cloned().unwrap_or(DbColumn {
                    name,
                    type_name: String::new(),
                    nullable: true,
                    primary: false,
                })
            })
            .collect();
        data
    })
}

fn execute_odbc(conn: &OdbcConnection<'_>, sql: &str) -> Result<DbQueryResult, String> {
    let mut cursor = conn
        .execute(sql, (), Some(OPERATION_TIMEOUT.as_secs() as usize))
        .map_err(|error| error.to_string())?;
    let Some(mut cursor) = cursor.take() else {
        return Ok(DbQueryResult {
            columns: Vec::new(),
            rows: Vec::new(),
            message: "语句已执行".to_string(),
        });
    };
    let columns: Vec<String> = cursor
        .column_names()
        .map_err(|error| error.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    let mut buffers = TextRowSet::for_cursor(ODBC_BATCH, &mut cursor, Some(8192))
        .map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut cursor = cursor
        .bind_buffer(&mut buffers)
        .map_err(|error| error.to_string())?;
    'batches: while let Some(batch) = cursor.fetch().map_err(|error| error.to_string())? {
        for row_index in 0..batch.num_rows() {
            let row = (0..batch.num_cols())
                .map(|column_index| {
                    batch
                        .at(column_index, row_index)
                        .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                        .unwrap_or_else(|| "NULL".to_string())
                })
                .collect();
            rows.push(row);
            if rows.len() >= TABLE_ROWS {
                break 'batches;
            }
        }
    }
    Ok(DbQueryResult {
        message: format!("返回 {} 行", rows.len()),
        columns,
        rows,
    })
}

fn query_odbc_rows(
    conn: &OdbcConnection<'_>,
    sql: &str,
    limit: usize,
) -> Result<(Vec<String>, Vec<Vec<String>>, bool), String> {
    let mut cursor = conn
        .execute(sql, (), Some(OPERATION_TIMEOUT.as_secs() as usize))
        .map_err(|error| error.to_string())?;
    let Some(mut cursor) = cursor.take() else {
        return Ok((Vec::new(), Vec::new(), false));
    };
    let columns: Vec<String> = cursor
        .column_names()
        .map_err(|error| error.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|error| error.to_string())?;
    let mut buffers = TextRowSet::for_cursor(ODBC_BATCH, &mut cursor, Some(8192))
        .map_err(|error| error.to_string())?;
    let mut rows = Vec::new();
    let mut cursor = cursor
        .bind_buffer(&mut buffers)
        .map_err(|error| error.to_string())?;
    let mut truncated = false;
    'batches: while let Some(batch) = cursor.fetch().map_err(|error| error.to_string())? {
        for row_index in 0..batch.num_rows() {
            if rows.len() >= limit {
                truncated = true;
                break 'batches;
            }
            rows.push(
                (0..batch.num_cols())
                    .map(|column_index| {
                        batch
                            .at(column_index, row_index)
                            .map(|bytes| String::from_utf8_lossy(bytes).into_owned())
                            .unwrap_or_else(|| "NULL".to_string())
                    })
                    .collect(),
            );
        }
    }
    Ok((columns, rows, truncated))
}

fn update_row_odbc(
    conn: &OdbcConnection<'_>,
    table: &DbTable,
    column: &str,
    value: &str,
    keys: &[(String, String)],
) -> Result<(), String> {
    if keys.is_empty() {
        return Err("表没有主键，无法定位要更新的行".to_string());
    }
    let table = qualified_odbc(conn, table).ok_or_else(|| "表名不能为空".to_string())?;
    let conditions = keys
        .iter()
        .map(|(key, value)| format!("{} = {}", quote_odbc(key, conn), sql_string(value)))
        .collect::<Vec<_>>()
        .join(" AND ");
    let sql = format!(
        "UPDATE {table} SET {} = {} WHERE {conditions}",
        quote_odbc(column, conn),
        sql_string(value)
    );
    execute_odbc_statement(conn, &sql)
}

fn insert_row_odbc(conn: &OdbcConnection<'_>, table: &DbTable) -> Result<(), String> {
    let table = qualified_odbc(conn, table).ok_or_else(|| "表名不能为空".to_string())?;
    execute_odbc_statement(conn, &format!("INSERT INTO {table} DEFAULT VALUES"))
}

fn delete_row_odbc(
    conn: &OdbcConnection<'_>,
    table: &DbTable,
    keys: &[(String, String)],
) -> Result<(), String> {
    if keys.is_empty() {
        return Err("表没有主键，无法定位要删除的行".to_string());
    }
    let table = qualified_odbc(conn, table).ok_or_else(|| "表名不能为空".to_string())?;
    let conditions = keys
        .iter()
        .map(|(key, value)| format!("{} = {}", quote_odbc(key, conn), sql_string(value)))
        .collect::<Vec<_>>()
        .join(" AND ");
    execute_odbc_statement(conn, &format!("DELETE FROM {table} WHERE {conditions}"))
}

fn execute_odbc_statement(conn: &OdbcConnection<'_>, sql: &str) -> Result<(), String> {
    conn.execute(sql, (), Some(OPERATION_TIMEOUT.as_secs() as usize))
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn odbc_text<const N: usize>(value: &VarCharArray<N>) -> String {
    value
        .as_str()
        .ok()
        .flatten()
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------------------
// SQL 构造与工具
// ---------------------------------------------------------------------------

fn is_query(sql: &str) -> bool {
    let keyword = sql
        .trim_start()
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    matches!(
        keyword.as_str(),
        "SELECT" | "WITH" | "SHOW" | "PRAGMA" | "EXPLAIN" | "DESCRIBE" | "DESC" | "VALUES"
    )
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''"))
}

fn quote_ident(value: &str, engine: DatabaseEngine) -> String {
    match engine {
        DatabaseEngine::MySql => format!("`{}`", value.replace('`', "``")),
        _ => format!("\"{}\"", value.replace('"', "\"\"")),
    }
}

fn qualified(table: &DbTable, engine: DatabaseEngine) -> String {
    match engine {
        DatabaseEngine::Sqlite => quote_ident(&table.name, engine),
        _ => {
            let mut parts = Vec::new();
            if !table.schema.is_empty() {
                parts.push(quote_ident(&table.schema, engine));
            }
            parts.push(quote_ident(&table.name, engine));
            parts.join(".")
        }
    }
}

fn qualified_odbc(conn: &OdbcConnection<'_>, table: &DbTable) -> Option<String> {
    let quote = conn.identifier_quote_char().ok().flatten().unwrap_or('"');
    let quote_part = |value: &str| {
        let mut out = String::new();
        out.push(quote);
        for ch in value.chars() {
            if ch == quote {
                out.push(quote);
            }
            out.push(ch);
        }
        out.push(quote);
        out
    };
    let mut parts = Vec::new();
    if !table.catalog.is_empty() {
        parts.push(quote_part(&table.catalog));
    }
    if !table.schema.is_empty() {
        parts.push(quote_part(&table.schema));
    }
    if table.name.is_empty() {
        return None;
    }
    parts.push(quote_part(&table.name));
    Some(parts.join("."))
}

fn quote_odbc(value: &str, conn: &OdbcConnection<'_>) -> String {
    let quote = conn.identifier_quote_char().ok().flatten().unwrap_or('"');
    format!(
        "{quote}{}{quote}",
        value.replace(quote, &format!("{quote}{quote}"))
    )
}

fn update_sql(
    engine: DatabaseEngine,
    table: &DbTable,
    column: &str,
    value: &str,
    keys: &[(String, String)],
) -> Result<String, String> {
    if keys.is_empty() {
        return Err("表没有主键，无法定位要更新的行".to_string());
    }
    let table_name = if engine == DatabaseEngine::Odbc {
        // ODBC 的限定名由调用方无法取得连接，使用普通三段名。
        odbc_qualified_plain(table)
    } else {
        qualified(table, engine)
    };
    let conditions = keys
        .iter()
        .map(|(key, value)| format!("{} = {}", quote_ident(key, engine), sql_string(value)))
        .collect::<Vec<_>>()
        .join(" AND ");
    Ok(format!(
        "UPDATE {table_name} SET {} = {} WHERE {conditions}",
        quote_ident(column, engine),
        sql_string(value)
    ))
}

fn insert_sql(engine: DatabaseEngine, table: &DbTable) -> String {
    let table_name = if engine == DatabaseEngine::Odbc {
        odbc_qualified_plain(table)
    } else {
        qualified(table, engine)
    };
    if engine == DatabaseEngine::MySql {
        format!("INSERT INTO {table_name} () VALUES ()")
    } else {
        format!("INSERT INTO {table_name} DEFAULT VALUES")
    }
}

fn delete_sql(
    engine: DatabaseEngine,
    table: &DbTable,
    keys: &[(String, String)],
) -> Result<String, String> {
    if keys.is_empty() {
        return Err("表没有主键，无法定位要删除的行".to_string());
    }
    let table_name = if engine == DatabaseEngine::Odbc {
        odbc_qualified_plain(table)
    } else {
        qualified(table, engine)
    };
    let conditions = keys
        .iter()
        .map(|(key, value)| format!("{} = {}", quote_ident(key, engine), sql_string(value)))
        .collect::<Vec<_>>()
        .join(" AND ");
    Ok(format!("DELETE FROM {table_name} WHERE {conditions}"))
}

fn odbc_qualified_plain(table: &DbTable) -> String {
    let mut parts = Vec::new();
    if !table.catalog.is_empty() {
        parts.push(format!("\"{}\"", table.catalog.replace('"', "\"\"")));
    }
    if !table.schema.is_empty() {
        parts.push(format!("\"{}\"", table.schema.replace('"', "\"\"")));
    }
    parts.push(format!("\"{}\"", table.name.replace('"', "\"\"")));
    parts.join(".")
}

#[cfg(test)]
mod tests {
    use super::{DatabaseConnection, DatabaseEngine, quote_ident, sql_string};

    #[test]
    fn connection_urls_escape_credentials() {
        let connection = DatabaseConnection {
            engine: DatabaseEngine::Postgres,
            host: "db.example.com".into(),
            port: 5432,
            database: "app".into(),
            username: "user".into(),
            ..DatabaseConnection::default()
        };
        let url = connection.sqlx_url("p@ss word");
        assert!(url.starts_with("postgres://user:p%40ss%20word@db.example.com:5432/app"));
    }

    #[test]
    fn sqlite_schema_and_rows_round_trip() {
        let path =
            std::env::temp_dir().join(format!("polariscode-db-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let connection = DatabaseConnection {
            engine: DatabaseEngine::Sqlite,
            name: "test".into(),
            file_path: path.to_string_lossy().to_string(),
            ..DatabaseConnection::default()
        };
        let (session, events) = super::spawn(connection, String::new()).expect("worker starts");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        runtime.block_on(async {
            assert!(matches!(
                events.recv().await,
                Some(super::DatabaseEvent::Connecting)
            ));
            assert!(matches!(
                events.recv().await,
                Some(super::DatabaseEvent::Connected { .. })
            ));
            session.execute("CREATE TABLE items (id INTEGER PRIMARY KEY, name TEXT)".into());
            assert!(matches!(
                events.recv().await,
                Some(super::DatabaseEvent::Query(_))
            ));
            session.load_schema();
            let schema = events.recv().await.expect("schema");
            let super::DatabaseEvent::Schema { tables } = schema else {
                panic!("expected schema");
            };
            assert!(tables.iter().any(|table| table.name == "items"));
            session.load_table(
                tables
                    .into_iter()
                    .find(|table| table.name == "items")
                    .unwrap(),
            );
            let data = events.recv().await.expect("table");
            let super::DatabaseEvent::Table(data) = data else {
                panic!("expected table");
            };
            assert!(
                data.columns
                    .iter()
                    .any(|column| column.name == "id" && column.primary)
            );
            session.shutdown();
        });
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn identifiers_and_values_are_quoted() {
        assert_eq!(quote_ident("a\"b", DatabaseEngine::Postgres), "\"a\"\"b\"");
        assert_eq!(quote_ident("a`b", DatabaseEngine::MySql), "`a``b`");
        assert_eq!(sql_string("O'Reilly"), "'O''Reilly'");
    }
}
