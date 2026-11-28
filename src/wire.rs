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
#[derive(Debug, Clone, PartialEq, Eq)]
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
    Int64(i64),
    Float64(f64),
    /// 文本（数值/日期/时间戳的**规范文本**可由引擎产出；wire 再转二进制）
    Text(String),
    Bytes(Vec<u8>),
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
