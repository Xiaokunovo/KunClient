//! SQLite 封装（rusqlite / bundled）。Node 版的 sql.js 是「整库 export 重写」，
//! rusqlite 每次写都是真落盘，`saveDb()` 在本移植中为 no-op（仅为对齐调用点）。

use std::path::Path;
use std::sync::Mutex;

use base64::Engine;
use rusqlite::types::ValueRef;
use rusqlite::{params_from_iter, Connection};
use serde_json::{json, Map, Value};

/// 动态查询参数（Node 里 db.exec(sql, [params]) 的 params 一律按此推断类型）。
#[derive(Debug, Clone)]
pub enum Param {
    Null,
    Int(i64),
    Real(f64),
    Text(String),
    Blob(Vec<u8>),
}

impl From<i64> for Param {
    fn from(v: i64) -> Self { Param::Int(v) }
}
impl From<i32> for Param {
    fn from(v: i32) -> Self { Param::Int(v as i64) }
}
impl From<usize> for Param {
    fn from(v: usize) -> Self { Param::Int(v as i64) }
}
impl From<f64> for Param {
    fn from(v: f64) -> Self { Param::Real(v) }
}
impl From<bool> for Param {
    fn from(v: bool) -> Self { Param::Int(if v { 1 } else { 0 }) }
}
impl From<&str> for Param {
    fn from(v: &str) -> Self { Param::Text(v.to_string()) }
}
impl From<String> for Param {
    fn from(v: String) -> Self { Param::Text(v) }
}
impl From<&String> for Param {
    fn from(v: &String) -> Self { Param::Text(v.clone()) }
}
impl From<Option<i64>> for Param {
    fn from(v: Option<i64>) -> Self { v.map(Param::Int).unwrap_or(Param::Null) }
}
impl From<Option<String>> for Param {
    fn from(v: Option<String>) -> Self { v.map(Param::Text).unwrap_or(Param::Null) }
}
impl From<serde_json::Value> for Param {
    fn from(v: serde_json::Value) -> Self {
        match v {
            serde_json::Value::Null => Param::Null,
            serde_json::Value::Bool(b) => Param::Int(if b { 1 } else { 0 }),
            serde_json::Value::Number(n) => n
                .as_i64()
                .map(Param::Int)
                .or_else(|| n.as_f64().map(Param::Real))
                .unwrap_or(Param::Null),
            serde_json::Value::String(s) => Param::Text(s),
            other => Param::Text(other.to_string()),
        }
    }
}
impl From<Option<&str>> for Param {
    fn from(v: Option<&str>) -> Self { v.map(|s| Param::Text(s.to_string())).unwrap_or(Param::Null) }
}

pub trait IntoParams {
    fn into_params(self) -> Vec<Param>;
}
impl IntoParams for Vec<Param> {
    fn into_params(self) -> Vec<Param> { self }
}
impl IntoParams for Vec<&str> {
    fn into_params(self) -> Vec<Param> { self.into_iter().map(Param::from).collect() }
}

fn param_to_sqlite(p: &Param) -> rusqlite::types::Value {
    match p {
        Param::Null => rusqlite::types::Value::Null,
        Param::Int(v) => rusqlite::types::Value::Integer(*v),
        Param::Real(v) => rusqlite::types::Value::Real(*v),
        Param::Text(v) => rusqlite::types::Value::Text(v.clone()),
        Param::Blob(v) => rusqlite::types::Value::Blob(v.clone()),
    }
}

fn value_to_json(v: ValueRef<'_>) -> Value {
    match v {
        ValueRef::Null => Value::Null,
        ValueRef::Integer(i) => json!(i),
        ValueRef::Real(f) => serde_json::Number::from_f64(f).map(Value::Number).unwrap_or(Value::Null),
        ValueRef::Text(s) => Value::String(String::from_utf8_lossy(s).into_owned()),
        ValueRef::Blob(b) => Value::String(base64::engine::general_purpose::STANDARD.encode(b)),
    }
}

pub struct Db {
    conn: Mutex<Connection>,
    /// 实际打开的库文件路径（内存库为 None）。
    /// 维护程序要靠它读文件大小 / WAL，**不能用 config.db_file()**：
    /// 测试和自定义 DB_PATH 下两者可能不是同一个文件。
    path: Option<std::path::PathBuf>,
}

fn rows_to_json(stmt: &mut rusqlite::Statement<'_>, params: &[Param]) -> rusqlite::Result<Vec<Value>> {
    let columns: Vec<String> = stmt.column_names().into_iter().map(|s| s.to_string()).collect();
    let iter = stmt.query_map(params_from_iter(params.iter().map(param_to_sqlite)), |row| {
        let mut obj = Map::with_capacity(columns.len());
        for (i, col) in columns.iter().enumerate() {
            obj.insert(col.clone(), value_to_json(row.get_ref(i)?));
        }
        Ok(Value::Object(obj))
    })?;
    iter.collect()
}

impl Db {
    pub fn open(path: &Path) -> Result<Self, rusqlite::Error> {
        let conn = Connection::open(path)?;
        conn.execute_batch("PRAGMA busy_timeout = 5000;")?;
        Ok(Self { conn: Mutex::new(conn), path: Some(path.to_path_buf()) })
    }

    /// 测试用内存库
    #[cfg(test)]
    pub fn open_memory() -> Result<Self, rusqlite::Error> {
        let conn = Connection::open_in_memory()?;
        Ok(Self { conn: Mutex::new(conn), path: None })
    }

    /// 实际库文件路径（内存库为 None）
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn conn(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().expect("db mutex poisoned")
    }

    /// 查询多行（Node `rowsToArr`）
    pub fn query_all(&self, sql: &str, params: Vec<Param>) -> rusqlite::Result<Vec<Value>> {
        let conn = self.conn();
        let mut stmt = conn.prepare(sql)?;
        rows_to_json(&mut stmt, &params)
    }

    /// 查询单行（Node `rowToObj`）
    pub fn query_one(&self, sql: &str, params: Vec<Param>) -> rusqlite::Result<Option<Value>> {
        Ok(self.query_all(sql, params)?.into_iter().next())
    }

    /// 执行写语句，返回影响行数
    pub fn run(&self, sql: &str, params: Vec<Param>) -> rusqlite::Result<usize> {
        let conn = self.conn();
        conn.execute(sql, params_from_iter(params.iter().map(param_to_sqlite)))
    }

    /// 纯脚本执行（建表等），不含参数
    pub fn exec_batch(&self, sql: &str) -> rusqlite::Result<()> {
        self.conn().execute_batch(sql)
    }

    pub fn count(&self, sql: &str, params: Vec<Param>) -> i64 {
        self.query_one(sql, params)
            .ok()
            .flatten()
            .and_then(|row| {
                row.as_object()
                    .and_then(|o| o.values().next().cloned())
                    .and_then(|v| v.as_i64())
            })
            .unwrap_or(0)
    }

    pub fn last_insert_rowid(&self) -> i64 {
        self.conn().last_insert_rowid()
    }

    /// 执行 INSERT 并在**同一把连接锁内**取回自增 id。
    /// 分开调 `run` + `last_insert_rowid` 时，并发请求会在两次加锁之间串号。
    pub fn run_and_rowid(&self, sql: &str, params: Vec<Param>) -> rusqlite::Result<i64> {
        let conn = self.conn();
        conn.execute(sql, params_from_iter(params.iter().map(param_to_sqlite)))?;
        Ok(conn.last_insert_rowid())
    }

    /// 事务：BEGIN → f(&Connection) → COMMIT；出错 ROLLBACK。
    pub fn with_tx<R>(
        &self,
        f: impl FnOnce(&Connection) -> rusqlite::Result<R>,
    ) -> rusqlite::Result<R> {
        let conn = self.conn();
        conn.execute_batch("BEGIN")?;
        match f(&conn) {
            Ok(v) => {
                conn.execute_batch("COMMIT")?;
                Ok(v)
            }
            Err(e) => {
                let _ = conn.execute_batch("ROLLBACK");
                Err(e)
            }
        }
    }

    /// 建全部表（与 Node server.js 的 CREATE TABLE 语句一一对应，字段/缺省值不变）
    pub fn init_schema(&self) -> rusqlite::Result<()> {
        self.exec_batch(
            r#"
CREATE TABLE IF NOT EXISTS users (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    username TEXT UNIQUE NOT NULL,
    password TEXT NOT NULL,
    email TEXT DEFAULT '',
    role TEXT DEFAULT 'user',
    status TEXT DEFAULT 'active',
    signature TEXT DEFAULT '',
    email_login_enabled INTEGER DEFAULT 1,
    login_notify_enabled INTEGER DEFAULT 1,
    created_at TEXT DEFAULT (datetime('now')),
    last_login TEXT,
    vip_level TEXT DEFAULT 'normal',
    agent_id INTEGER DEFAULT NULL,
    terms_accepted_at TEXT,
    legal_version INTEGER DEFAULT 0,
    session_epoch INTEGER DEFAULT 0
);
            "#,
        )?;
        // users 补列（Node 版逐个 try { ALTER } catch 吞错）
        for ddl in [
            "ALTER TABLE users ADD COLUMN signature TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN email_login_enabled INTEGER DEFAULT 1",
            "ALTER TABLE users ADD COLUMN login_notify_enabled INTEGER DEFAULT 1",
            "ALTER TABLE users ADD COLUMN avatar TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN vip_expire_at TEXT",
            "ALTER TABLE users ADD COLUMN vip_level TEXT DEFAULT 'normal'",
            "ALTER TABLE users ADD COLUMN agent_id INTEGER DEFAULT NULL",
            "ALTER TABLE users ADD COLUMN terms_accepted_at TEXT",
            "ALTER TABLE users ADD COLUMN legal_version INTEGER DEFAULT 0",
            "ALTER TABLE users ADD COLUMN cross_border_consent_at TEXT",
            "ALTER TABLE users ADD COLUMN session_epoch INTEGER DEFAULT 0",
            "ALTER TABLE users ADD COLUMN banned_until TEXT",
            "ALTER TABLE users ADD COLUMN ban_reason TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN ban_level TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN mid_strike INTEGER DEFAULT 0",
            "ALTER TABLE users ADD COLUMN mid_strike_day TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN email TEXT DEFAULT ''",
            "ALTER TABLE users ADD COLUMN two_factor_enabled INTEGER DEFAULT 0",
        ] {
            let _ = self.run(ddl, vec![]);
        }

        self.exec_batch(
            r#"
CREATE TABLE IF NOT EXISTS env_reports (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    username TEXT DEFAULT '',
    level TEXT NOT NULL,
    signal TEXT NOT NULL,
    detail TEXT DEFAULT '',
    build TEXT DEFAULT '',
    ip TEXT DEFAULT '',
    created_at TEXT DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_env_reports_user ON env_reports(user_id, created_at);
CREATE INDEX IF NOT EXISTS idx_env_reports_sig ON env_reports(signal, created_at);

CREATE TABLE IF NOT EXISTS env_challenges (
    nonce TEXT PRIMARY KEY,
    user_id INTEGER NOT NULL,
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS appeals (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    username TEXT DEFAULT '',
    ban_reason TEXT DEFAULT '',
    content TEXT NOT NULL,
    contact TEXT DEFAULT '',
    status TEXT DEFAULT 'pending',
    reply TEXT DEFAULT '',
    handled_by INTEGER,
    handled_at TEXT,
    ip TEXT DEFAULT '',
    created_at TEXT DEFAULT (datetime('now'))
);
CREATE INDEX IF NOT EXISTS idx_appeals_user ON appeals(user_id, created_at);

CREATE TABLE IF NOT EXISTS feature_usage (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER NOT NULL,
    feature_key TEXT NOT NULL,
    day TEXT NOT NULL,
    count INTEGER NOT NULL DEFAULT 0
);
CREATE UNIQUE INDEX IF NOT EXISTS idx_feature_usage ON feature_usage(user_id, feature_key, day);

CREATE TABLE IF NOT EXISTS user_modules (
    user_id INTEGER NOT NULL,
    module_id TEXT NOT NULL,
    expire_at TEXT,
    granted_by INTEGER,
    granted_at TEXT,
    note TEXT,
    PRIMARY KEY (user_id, module_id)
);

CREATE TABLE IF NOT EXISTS banned_ips (
    ip TEXT PRIMARY KEY,
    reason TEXT DEFAULT '',
    created_by INTEGER,
    created_at TEXT,
    expire_at TEXT
);

CREATE TABLE IF NOT EXISTS env_bans (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    level TEXT DEFAULT '',
    days INTEGER DEFAULT 0,
    reason TEXT DEFAULT '',
    created_at TEXT
);

CREATE TABLE IF NOT EXISTS login_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    username TEXT,
    login_time TEXT DEFAULT (datetime('now')),
    ip_address TEXT,
    status TEXT
);

CREATE TABLE IF NOT EXISTS license_keys (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    key_code TEXT UNIQUE NOT NULL,
    user_id INTEGER DEFAULT NULL,
    status TEXT DEFAULT 'active',
    max_devices INTEGER DEFAULT 1,
    created_at TEXT DEFAULT (datetime('now')),
    expires_at TEXT DEFAULT NULL,
    days INTEGER DEFAULT 0,
    owner_id INTEGER DEFAULT NULL,
    grant_level TEXT DEFAULT 'vip'
);
            "#,
        )?;
        for ddl in [
            "ALTER TABLE license_keys ADD COLUMN days INTEGER DEFAULT 0",
            "ALTER TABLE license_keys ADD COLUMN owner_id INTEGER DEFAULT NULL",
            "ALTER TABLE license_keys ADD COLUMN grant_level TEXT DEFAULT 'vip'",
            "ALTER TABLE login_logs ADD COLUMN device_info TEXT DEFAULT ''",
            "ALTER TABLE login_logs ADD COLUMN login_app TEXT DEFAULT ''",
        ] {
            let _ = self.run(ddl, vec![]);
        }

        self.exec_batch(
            r#"
CREATE TABLE IF NOT EXISTS verification_codes (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    email TEXT NOT NULL,
    code TEXT NOT NULL,
    type TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS usage_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    username TEXT,
    feature TEXT NOT NULL,
    detail TEXT DEFAULT '',
    ip_address TEXT DEFAULT '',
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS app_settings (
    key TEXT PRIMARY KEY,
    value TEXT DEFAULT ''
);

CREATE TABLE IF NOT EXISTS feedback (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    username TEXT DEFAULT '',
    email TEXT DEFAULT '',
    category TEXT DEFAULT 'bug',
    title TEXT NOT NULL,
    content TEXT NOT NULL,
    contact TEXT DEFAULT '',
    status TEXT DEFAULT 'open',
    reply TEXT DEFAULT '',
    created_at TEXT DEFAULT (datetime('now')),
    updated_at TEXT DEFAULT (datetime('now'))
);

CREATE TABLE IF NOT EXISTS client_logs (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    username TEXT DEFAULT '',
    build TEXT DEFAULT '',
    note TEXT DEFAULT '',
    size INTEGER DEFAULT 0,
    file TEXT DEFAULT '',
    ip TEXT DEFAULT '',
    status TEXT DEFAULT 'new',
    created_at TEXT DEFAULT (datetime('now'))
);

-- 刷机操作记录：客户端每次 EDL/Fastboot/MTK 动作自动上报一条。
--
-- 与 client_logs 的区别：client_logs 是用户**手动上传的日志文件**（排查问题用，
-- 一个文件一行）；本表是**每一次刷机操作的机读记录**，用来回答
-- 「这个账号在什么时间对哪台设备做了什么、成功没有、耗时多久」。
--
-- 所有字段都可为空：老客户端不上报也不该报错。
CREATE TABLE IF NOT EXISTS flash_records (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id INTEGER,
    username TEXT DEFAULT '',
    -- 动作（读分区表 / 刷分区 / 擦除 …），已由客户端翻成人话
    operation TEXT DEFAULT '',
    -- 设备标识：序列号或型号，便于按设备回溯
    device TEXT DEFAULT '',
    -- 固件包目录或名称
    package TEXT DEFAULT '',
    -- 涉及的分区（逗号分隔）
    partitions TEXT DEFAULT '',
    -- 1=成功 0=失败
    success INTEGER DEFAULT 0,
    -- 失败原因或结果摘要
    message TEXT DEFAULT '',
    -- 客户端耗时（毫秒）
    duration_ms INTEGER DEFAULT 0,
    -- 客户端本地时间（毫秒时间戳），与服务器 created_at 可能有时差
    client_time_ms INTEGER DEFAULT 0,
    ip TEXT DEFAULT '',
    -- 客户端版本，便于区分老客户端
    app_version TEXT DEFAULT '',
    -- 本次刷机伴随的整份操作日志（客户端上传）
    log TEXT DEFAULT '',
    created_at TEXT DEFAULT (datetime('now'))
);

CREATE INDEX IF NOT EXISTS idx_flash_records_user ON flash_records(user_id, id DESC);
CREATE INDEX IF NOT EXISTS idx_flash_records_created ON flash_records(created_at DESC);
CREATE INDEX IF NOT EXISTS idx_client_logs_user ON client_logs(user_id, created_at);
            "#,
        )?;
        // 老库迁移：刷机记录新增整份操作日志列（已有表时 CREATE TABLE 不会补列）。
        let _ = self.run("ALTER TABLE flash_records ADD COLUMN log TEXT DEFAULT ''", vec![]);
        Ok(())
    }
}

/// Node 的 saveDb：rusqlite 直连落盘，无需整库重写。
pub fn save_db() {}

// ─────────────────────────── app_settings 读写（getSetting/setSetting） ───────────────────────────

pub fn get_setting(db: &Db, key: &str, fallback: &str) -> String {
    match db.query_one("SELECT value FROM app_settings WHERE key = ?", vec![key.into()]) {
        Ok(Some(row)) => row
            .get("value")
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| fallback.to_string()),
        _ => fallback.to_string(),
    }
}

pub fn set_setting(db: &Db, key: &str, value: &str) {
    let exists = db
        .query_one("SELECT key FROM app_settings WHERE key = ?", vec![key.into()])
        .ok()
        .flatten()
        .is_some();
    let sql = if exists {
        "UPDATE app_settings SET value = ? WHERE key = ?"
    } else {
        "INSERT INTO app_settings (key, value) VALUES (?, ?)"
    };
    let res = if exists {
        db.run(sql, vec![value.into(), key.into()])
    } else {
        db.run(sql, vec![key.into(), value.into()])
    };
    if let Err(e) = res {
        eprintln!("[Settings] 写入失败: {}", e);
    }
}

pub fn seed_setting(db: &Db, key: &str, value: &str) {
    let exists = db
        .query_one("SELECT key FROM app_settings WHERE key = ?", vec![key.into()])
        .ok()
        .flatten()
        .is_some();
    if !exists {
        let _ = db.run("INSERT INTO app_settings (key, value) VALUES (?, ?)", vec![key.into(), value.into()]);
    }
}
