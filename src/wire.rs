//! Wire 层最小契约（C1：wire 从 dendro monorepo 迁入 `-sql` 的下沉层）。
//!
//! 本模块**不依赖 dendro-core**，保住 dendro-sql「IO-free、纯度、
//! 不依赖 dendro-core」硬约束。协议层（`dendro-pgwire` / `dendro-mywire`
//! wire member crate）只做「字节 ↔ 结果集」、无业务逻辑，
//! 通过 [`WireSession`] 与**引擎**解耦：
//!
//! ```text
//! dendro-pgwire / dendro-mywire  (member crate; 纯协议; 依赖 dendro-sql, 不依赖 dendro-core)
//!        │  Box<dyn WireSession>
//!        ▼
//! WireSession 实现方:
//!   - dendro-core::Session            (re-export + impl; 现有引擎)
//!   - dendro-db-engine 后端适配器      (frontend 模式 / 模式2)
//!   - 模式1 网关适配器                 (dendro-parse→dendro-ir→emit_target_sql→目标库)
//! ```
//!
//! # 与 dendro-core 的关系（S0a → S0b）
//! 本 crate 的 [`WireSession`] 形状**对齐** `dendro_core::engine::WireSession`
//! （`exec` / `set_dialect` / `set_user` / `cancel_token` / `prepare` /
//! `exec_prepared` / `close_prepared` / `txn_status`），但**类型归属换到 dendro-sql**。
//! 复用 [`crate::SqlDialect`]（`Pg|MySql|Sqlite`，唯一分派点）与
//! [`crate::SqlError`]（已带 **SQLSTATE，PG/MySQL 协议层共用映射**）。
//!
//! 目前 `SqlValue`/`ColType`/`Output`/`RecordSet` 为 dendro-sql 侧**最小**集合；
//! **S0b** 再与 dendro-core 的 Arrow 版 `RecordSet` 统一，并让 dendro-core
//! `re-export` + `impl WireSession for Session`、dendro-server 改依赖。

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use crate::dialect::SqlDialect;
use crate::error::SqlError;

/// 结果 `Result` 别名（wire 层错误用 dendro-sql `SqlError`，自带 SQLSTATE）。
pub type WireResult<T> = Result<T, SqlError>;

// ---------------------------------------------------------------------------
// 列类型 / 值 / 行集（最小；Arrow 版对齐在 S0b）
// ---------------------------------------------------------------------------

/// 物理列类型（wire 编码输入；方言渲染在各 wire member 侧）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColType {
    Bool,
    Int16,
    Int32,
    Int64,
    Float32,
    Float64,
    Text,
    VarChar(u32),
    Char(u32),
    Bytes,
    Date,
    Timestamp,
    TimestampTz,
    Numeric,
    Json,
    Jsonb,
    Uuid,
    Null,
    Unknown,
}

/// 一个 SQL 值（行集元素；**保持方言中性**，渲染在 wire 层）。
#[derive(Debug, Clone, PartialEq)]
pub enum SqlValue {
    Null,
    Bool(bool),
    /// 32 位整数（PG int4 / 列类型 `ColType::Int32`）。S0b：对齐 dendro-core
    /// `SqlValue::Int32`，不静默拓宽到 Int64（OID 23 vs 20、二进制 4B vs 8B）。
    Int32(i32),
    Int64(i64),
    Float64(f64),
    /// 文本（数值/日期/时间戳的**规范文本**可由引擎产出；wire 再转二进制）
    Text(String),
    Bytes(Vec<u8>),
    /// 自 1970-01-01 的天数（PG `date`；OID 1082，4B binary）。S0b 下沉。
    Date32(i32),
    /// 自 Unix epoch 的毫秒数（PG `timestamp without time zone`；OID 1114，8B
    /// binary）。S0b 下沉。
    TimestampMs(i64),
}

/// 列元数据。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColumnMeta {
    pub name: String,
    pub col_type: ColType,
    pub nullable: bool,
}

/// 行集（**纯 Rust，无 Arrow**；S0b 与 dendro-core `RecordSet` 对齐）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RecordSet {
    pub columns: Vec<ColumnMeta>,
    pub rows: Vec<Vec<SqlValue>>,
}

/// `exec` / `exec_prepared` 的输出。
#[derive(Debug, Clone, PartialEq)]
pub enum Output {
    /// DDL/DML：tag 形如 `"INSERT 0 3"` / `"CREATE TABLE"`。
    Command { tag: String, affected: u64 },
    Rows(RecordSet),
}

/// 预编译语句元数据（`prepare` 返回）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PreparedMeta {
    pub param_types: Vec<ColType>,
    pub result_columns: Vec<ColumnMeta>,
}

// ---------------------------------------------------------------------------
// S0b：SqlValue::format_* 下沉 + 文本/类型映射（协议层共用，不依赖 dendro-core）
// ---------------------------------------------------------------------------

impl SqlValue {
    pub fn is_null(&self) -> bool {
        matches!(self, SqlValue::Null)
    }

    /// 协议无关类型名（诊断）。
    pub fn type_name(&self) -> &'static str {
        match self {
            SqlValue::Null => "unknown",
            SqlValue::Bool(_) => "boolean",
            SqlValue::Int32(_) => "int4",
            SqlValue::Int64(_) => "int8",
            SqlValue::Float64(_) => "float8",
            SqlValue::Text(_) => "text",
            SqlValue::Bytes(_) => "bytea",
            SqlValue::Date32(_) => "date",
            SqlValue::TimestampMs(_) => "timestamp",
        }
    }

    /// PG 类型 OID（SPEC 06 §2.3 口径；与 [`ColType::pg_oid`] 一致）。
    pub fn pg_oid(&self) -> u32 {
        match self {
            SqlValue::Null => 705,
            SqlValue::Bool(_) => 16,
            SqlValue::Int32(_) => 23,
            SqlValue::Int64(_) => 20,
            SqlValue::Float64(_) => 701,
            SqlValue::Text(_) => 25,
            SqlValue::Bytes(_) => 17,
            SqlValue::Date32(_) => 1082,
            SqlValue::TimestampMs(_) => 1114,
        }
    }

    /// `SqlValue::format_*` 下沉：协议 text 格式（None=NULL 列，非 Some("")）。
    /// 与 dendro-core `RecordSet::text_rows`/`cell_to_text` 对齐。
    pub fn format_text(&self) -> Option<String> {
        match self {
            SqlValue::Null => None,
            SqlValue::Bool(b) => Some(b.to_string()),
            SqlValue::Int32(i) => Some(i.to_string()),
            SqlValue::Int64(i) => Some(i.to_string()),
            SqlValue::Float64(f) => Some(format_f64(*f)),
            SqlValue::Text(s) => Some(s.clone()),
            SqlValue::Bytes(b) => Some(format!(
                "\\x{}",
                b.iter().map(|x| format!("{x:02x}")).collect::<String>()
            )),
            SqlValue::Date32(d) => Some(format_date(*d)),
            SqlValue::TimestampMs(ms) => Some(format_ts_ms(*ms)),
        }
    }
}

impl ColType {
    /// PG 类型 OID（SPEC 06 §2.3；与 dendro-core `ColType::pg_oid` 对齐，
    /// 额外 wire-only 变体映射到最近 PG 内建）。
    pub fn pg_oid(&self) -> u32 {
        match self {
            ColType::Bool => 16,
            ColType::Int16 => 21,
            ColType::Int32 => 23,
            ColType::Int64 => 20,
            ColType::Float32 => 700,
            ColType::Float64 => 701,
            ColType::Text | ColType::VarChar(_) => 25,
            ColType::Char(_) => 1042,
            ColType::Bytes => 17,
            ColType::Date => 1082,
            ColType::Timestamp => 1114,
            ColType::TimestampTz => 1184,
            ColType::Numeric => 1700,
            ColType::Json => 114,
            ColType::Jsonb => 3802,
            ColType::Uuid => 2950,
            ColType::Null => 705,
            ColType::Unknown => 705,
        }
    }

    /// PG `typlen`（-2 = 变长；对齐 pgwire `simple_query::typlen` 原口径）。
    pub fn typlen(&self) -> i16 {
        match self {
            ColType::Bool => 1,
            ColType::Int16 => 2,
            ColType::Int32 => 4,
            ColType::Int64 => 8,
            ColType::Float32 => 4,
            ColType::Float64 => 8,
            ColType::Date => 4,
            ColType::Timestamp | ColType::TimestampTz => 8,
            _ => -2,
        }
    }

    /// 协议无关类型名。
    pub fn type_name(&self) -> &'static str {
        match self {
            ColType::Bool => "boolean",
            ColType::Int16 => "smallint",
            ColType::Int32 => "integer",
            ColType::Int64 => "bigint",
            ColType::Float32 => "real",
            ColType::Float64 => "double precision",
            ColType::Text => "text",
            ColType::VarChar(_) => "character varying",
            ColType::Char(_) => "character",
            ColType::Bytes => "bytea",
            ColType::Date => "date",
            ColType::Timestamp => "timestamp without time zone",
            ColType::TimestampTz => "timestamp with time zone",
            ColType::Numeric => "numeric",
            ColType::Json => "json",
            ColType::Jsonb => "jsonb",
            ColType::Uuid => "uuid",
            ColType::Null => "null",
            ColType::Unknown => "unknown",
        }
    }
}

impl RecordSet {
    pub fn empty(columns: Vec<ColumnMeta>) -> Self {
        Self { columns, rows: Vec::new() }
    }
    /// 总行数。
    pub fn total_rows(&self) -> usize {
        self.rows.len()
    }
    /// 迭代为文本行（协议 text 格式），None=列内 NULL。
    /// 与 dendro-core `RecordSet::text_rows` 对齐（纯 Rust 版，无 Arrow）。
    pub fn text_rows(&self) -> Vec<Vec<Option<String>>> {
        self.rows
            .iter()
            .map(|r| r.iter().map(|c| c.format_text()).collect())
            .collect()
    }
}

/// PG 风格 float 输出（`SqlValue::format_*` 下沉；与 dendro-core
/// `format_f64` 一致）：整数省小数、保留最短可往返表示。
pub fn format_f64(v: f64) -> String {
    if v == v.trunc() && v.abs() < 1e15 {
        format!("{v:.0}")
    } else {
        format!("{v}")
    }
}

/// `days since 1970-01-01` → `YYYY-MM-DD`（PG `date`；Howard Hinnant
/// civil_from_days，与 dendro-core `format_date` 一致）。
pub fn format_date(days: i32) -> String {
    let (y, m, d) = civil_from_days(days as i64);
    format!("{y:04}-{m:02}-{d:02}")
}

/// `ms since Unix epoch` → `YYYY-MM-DD HH:MM:SS[.mmm]`（PG timestamp；
/// 与 dendro-core `format_ts_ms` 一致）。
pub fn format_ts_ms(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let rem = ms.rem_euclid(86_400_000);
    let (y, m, d) = civil_from_days(days);
    let hh = rem / 3_600_000;
    let mm = (rem % 3_600_000) / 60_000;
    let ss = (rem % 60_000) / 1000;
    let ms2 = rem % 1000;
    if ms2 == 0 {
        format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}")
    } else {
        format!("{y:04}-{m:02}-{d:02} {hh:02}:{mm:02}:{ss:02}.{ms2:03}")
    }
}

/// Howard Hinnant `civil_from_days`（与 dendro-core `civil_from_days` 一致）。
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// 逆运算 `days_from_civil`（与 dendro-core `days_from_civil` 一致）。
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

// ---------------------------------------------------------------------------
// ConnGuard / ConnSession（S-3；从 dendro-core::engine 下沉，保住 member 不依赖
// dendro-core；SQLSTATE 53300 用 dendro-sql `SqlError`）
// ---------------------------------------------------------------------------

/// 连接数守卫（S-3）：PG/MySQL 两协议可共享一个计数器（服务器装配时提供），
/// accept 时 `enter`、连接结束 `exit`。原子 RMW（fetch_update）防并发丢计数。
#[derive(Debug)]
pub struct ConnGuard {
    cur: std::sync::atomic::AtomicUsize,
    max: usize,
    /// 因超限被拒绝的连接次数（可观测）
    pub rejected: std::sync::atomic::AtomicU64,
}

impl ConnGuard {
    pub fn new(max: usize) -> Self {
        Self {
            cur: std::sync::atomic::AtomicUsize::new(0),
            max,
            rejected: std::sync::atomic::AtomicU64::new(0),
        }
    }
    /// 进入连接。超限 → 53300 too_many_connections（`rejected` +1）。`max==0` 不限。
    pub fn enter(&self) -> crate::error::Result<()> {
        if self.max == 0 {
            return Ok(());
        }
        match self.cur.fetch_update(
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
            |c| if c < self.max { Some(c + 1) } else { None },
        ) {
            Ok(_) => Ok(()),
            Err(_) => {
                self.rejected
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                Err(SqlError::new(
                    "53300",
                    format!("too many connections (max {max})", max = self.max),
                ))
            }
        }
    }
    /// 与 `enter` 对称的原子 RMW：load+store 在并发 `enter` 下会互相覆盖。
    pub fn exit(&self) {
        let _ = self.cur.fetch_update(
            std::sync::atomic::Ordering::AcqRel,
            std::sync::atomic::Ordering::Acquire,
            |c| if c > 0 { Some(c - 1) } else { None },
        );
    }
    pub fn active(&self) -> usize {
        self.cur.load(std::sync::atomic::Ordering::Acquire)
    }
    pub fn max(&self) -> usize {
        self.max
    }
}

/// 连接生命周期守卫（恐慌安全，S-3）：持有期间计数 +1，Drop（含 panic 展开
/// 时）必然 -1。与原 dendro-core `ConnSession` 同语义。
#[derive(Debug)]
pub struct ConnSession {
    guard: Arc<ConnGuard>,
}

impl ConnSession {
    /// 与原 dendro-core `ConnSession::enter` 同语义：内部再 `guard.enter()`。
    /// 注意 pgwire/mywire 装配层在 spawn 前已 `guard.enter()` 做超限预检，
    /// 与原 monorepo 行为逐字对齐（计数细节见 DEVIATIONS）。
    pub fn enter(guard: &Arc<ConnGuard>) -> crate::error::Result<Self> {
        guard.enter()?;
        Ok(Self { guard: guard.clone() })
    }
}

impl Drop for ConnSession {
    fn drop(&mut self) {
        self.guard.exit();
    }
}

// ---------------------------------------------------------------------------
// WireSession（从 dendro-core::engine::WireSession 下沉；形状对齐）
// ---------------------------------------------------------------------------

/// wire 层与引擎的唯一接缝。**Send**。
///
/// 与 `dendro_core::engine::WireSession` 对齐；dendro-core 的 `Session`
/// 可 `re-export` + `impl` 本 trait（S0b）。SQL 解析/改写/发射**在实现方内部**
/// （C2=B：`dendro-parse→dendro-ir`；模式1 `emit_target_sql`→目标库；模式2 输出 IR）。
pub trait WireSession: Send {
    /// 执行一条（可能含多语句的）SQL 字符串，返回输出序列。
    fn exec(&mut self, sql: &str) -> WireResult<Vec<Output>>;

    /// 方言声明（**传输适配器唯一赋值点**，连接建立时一次）：
    /// pgwire=`Pg` / mywire=`MySql` / dendro-sqlite=`Sqlite`（embed/C ABI 同语义）。
    /// 默认 no-op 供 mock。
    fn set_dialect(&mut self, _d: SqlDialect) {}

    /// 会话用户（pgwire startup 后注入）。默认 no-op。
    fn set_user(&mut self, _user: &str) {}

    /// 取消令牌（语句取消）。默认返回 dummy 供 mock。
    fn cancel_token(&self) -> Arc<AtomicBool> {
        Arc::new(AtomicBool::new(false))
    }

    /// 预编译。
    fn prepare(
        &mut self,
        name: &str,
        sql: &str,
        hint: &[ColType],
    ) -> WireResult<PreparedMeta>;

    /// 执行预编译。
    fn exec_prepared(&mut self, name: &str, params: &[SqlValue]) -> WireResult<Output>;

    /// 关闭预编译。
    fn close_prepared(&mut self, name: &str);

    /// ReadyForQuery 事务状态：`b'I'` 空闲 / `b'T'` 事务中 / `b'E'` 失败事务。
    fn txn_status(&self) -> u8 {
        b'I'
    }
}

// ---------------------------------------------------------------------------
// 测试：mock WireSession 证明 trait 可实现 + 默认方法 + 类型可用（不依赖 dendro-core）
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct MockSession {
        dialect: Option<SqlDialect>,
        user: Option<String>,
        prepared: Vec<String>,
    }

    impl WireSession for MockSession {
        fn exec(&mut self, sql: &str) -> WireResult<Vec<Output>> {
            Ok(vec![Output::Command {
                tag: format!("MOCK ({sql})"),
                affected: 0,
            }])
        }

        fn set_dialect(&mut self, d: SqlDialect) {
            self.dialect = Some(d);
        }

        fn set_user(&mut self, user: &str) {
            self.user = Some(user.to_string());
        }

        fn prepare(
            &mut self,
            name: &str,
            _sql: &str,
            _hint: &[ColType],
        ) -> WireResult<PreparedMeta> {
            self.prepared.push(name.to_string());
            Ok(PreparedMeta::default())
        }

        fn exec_prepared(&mut self, _name: &str, _params: &[SqlValue]) -> WireResult<Output> {
            Ok(Output::Rows(RecordSet::default()))
        }

        fn close_prepared(&mut self, name: &str) {
            self.prepared.retain(|n| n != name);
        }
    }

    #[test]
    fn mock_session_works_and_is_send() {
        fn assert_send<T: Send>() {}
        assert_send::<MockSession>();

        let mut s = MockSession::default();
        s.set_dialect(SqlDialect::Pg);
        s.set_user("alice");
        assert_eq!(s.dialect, Some(SqlDialect::Pg));
        assert_eq!(s.user.as_deref(), Some("alice"));

        // 默认方法
        assert!(!s.cancel_token().load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(s.txn_status(), b'I');

        let out = s.exec("SELECT 1").unwrap();
        assert_eq!(out.len(), 1);

        s.prepare("p", "SELECT $1", &[ColType::Int64]).unwrap();
        assert_eq!(s.prepared, vec!["p".to_string()]);
        s.close_prepared("p");
        assert!(s.prepared.is_empty());
    }

    #[test]
    fn output_and_recordset_shapes() {
        let rs = RecordSet {
            columns: vec![ColumnMeta {
                name: "n".into(),
                col_type: ColType::Int64,
                nullable: false,
            }],
            rows: vec![vec![SqlValue::Int64(1)]],
        };
        let out = Output::Rows(rs.clone());
        assert_eq!(out, Output::Rows(rs));
        assert_eq!(
            Output::Command { tag: "CREATE TABLE".into(), affected: 0 },
            Output::Command { tag: "CREATE TABLE".into(), affected: 0 }
        );
    }


    // ---- S0b 对齐/下沉 ----

    #[test]
    fn s0b_sqlvalue_extended_variants_and_format() {
        // 不静默拓宽：Int32 保留（不并入 Int64）
        assert_ne!(SqlValue::Int32(1), SqlValue::Int64(1));
        assert_eq!(SqlValue::Int32(7).pg_oid(), 23);
        assert_eq!(SqlValue::Int64(7).pg_oid(), 20);
        assert_eq!(SqlValue::Date32(0).format_text().as_deref(), Some("1970-01-01"));
        assert_eq!(
            SqlValue::TimestampMs(0).format_text().as_deref(),
            Some("1970-01-01 00:00:00")
        );
        assert_eq!(SqlValue::Null.format_text(), None);
        assert_eq!(SqlValue::Bool(true).format_text().as_deref(), Some("true"));
        // Bytes → \x + hex（与 dendro-core cell_to_text 对齐）
        assert_eq!(
            SqlValue::Bytes(vec![0x00, 0xff]).format_text().as_deref(),
            Some("\\x00ff")
        );
    }

    #[test]
    fn s0b_format_star_sinked() {
        assert_eq!(format_f64(3.0), "3");
        assert_eq!(format_f64(1.5), "1.5");
        assert_eq!(format_date(0), "1970-01-01");
        assert_eq!(format_date(10_957), "2000-01-01");
        assert_eq!(format_ts_ms(0), "1970-01-01 00:00:00");
        assert_eq!(format_ts_ms(946_684_800_123), "2000-01-01 00:00:00.123");
        // civil 往返
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2000, 1, 1), 10_957);
        assert_eq!(days_from_civil(1970, 1, 1), 0);
    }

    #[test]
    fn s0b_coltype_oids_typlen_and_text_rows() {
        assert_eq!(ColType::Int32.pg_oid(), 23);
        assert_eq!(ColType::Int64.pg_oid(), 20);
        assert_eq!(ColType::Text.pg_oid(), 25);
        assert_eq!(ColType::Date.pg_oid(), 1082);
        assert_eq!(ColType::Timestamp.pg_oid(), 1114);
        assert_eq!(ColType::Bool.typlen(), 1);
        assert_eq!(ColType::Int32.typlen(), 4);
        assert_eq!(ColType::Text.typlen(), -2);
        let rs = RecordSet {
            columns: vec![ColumnMeta { name: "a".into(), col_type: ColType::Int32, nullable: true }],
            rows: vec![vec![SqlValue::Int32(1)], vec![SqlValue::Null]],
        };
        assert_eq!(rs.total_rows(), 2);
        assert_eq!(
            rs.text_rows(),
            vec![vec![Some("1".to_string())], vec![None]]
        );
    }

    #[test]
    fn s0b_conn_guard_and_session() {
        use std::sync::Arc;
        let g = Arc::new(ConnGuard::new(1));
        assert_eq!(g.max(), 1);
        assert_eq!(g.active(), 0);
        {
            let _s1 = ConnSession::enter(&g).unwrap();
            assert_eq!(g.active(), 1);
            // 超限：53300 + rejected +1
            let err = ConnSession::enter(&g).unwrap_err();
            assert_eq!(err.state, "53300");
            assert_eq!(g.rejected.load(std::sync::atomic::Ordering::Relaxed), 1);
        }
        // Drop 回收（含正常路径）
        assert_eq!(g.active(), 0);
        // max==0 不限
        let g0 = Arc::new(ConnGuard::new(0));
        let _x = ConnSession::enter(&g0).unwrap();
    }

    #[test]
    fn sql_dialect_and_sql_error_reused() {
        // dendro-sql 自有 SqlDialect（唯一分派点）
        assert_ne!(SqlDialect::Pg, SqlDialect::MySql);
        assert_ne!(SqlDialect::Sqlite, SqlDialect::Pg);
        // SqlError 已带 SQLSTATE（PG/MySQL 协议层共用映射）
        let e = SqlError::undefined_table("no such table");
        assert_eq!(e.state, "42P01");
    }
}
