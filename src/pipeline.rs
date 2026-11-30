//! 网关构建块入口（C2=B + C4 + S4）：解析 → 元数据改写 → 中立方言 IR →
//! （网关模式）目标方言 SQL / （frontend 模式）IR 给 dendro-db-engine。
//!
//! 当前源方言支持 **SQLite**（grammar-owned lowering 已就绪）。PG/MySQL 待上游
//! P1/P2，此处**显式 `Unsupported`**，绝不静默降级到 sqlparser 路径。
//!
//! 纪律：`FailClosed`——lowering/legalize/emission 任一不愿表示即返回错误，
//! 有损由 `MigrationPolicy` 显式决定（默认 `Error`），不静默近似。

use dendro_ir::legalize::{MigrationPolicy, MigrationReport};
use dendro_ir::{Module, ValueId};

use crate::catalog::MetaProvider;
use crate::dialect::SqlDialect;
use crate::emit::emit_target_sql;
use crate::error::{Result, SqlError};

/// 输出形态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mode {
    /// 模式1 网关：IR → 目标库 SQL（`target` 如 `pg-16` / `mysql-8.0` / `sqlite-3.50`）。
    Gateway { target: String },
    /// 模式2 内嵌/frontend：直接输出中立方言 IR（给 dendro-db-engine）。
    Frontend,
}

/// 准备结果。
///
/// - **同方言 Gateway（直接还原）**：`direct=true`，`sql=Some(方言 AST 重建)`，
///   `module/root=None`（不经过 std lower，避免跨方言转换损失）。
/// - **跨方言 Gateway**：`direct=false`，`module/root` + `sql/report`（legalize 产物）。
/// - **Frontend**：`module/root` + `sql=None`。
#[derive(Debug)]
pub struct Prepared {
    pub module: Option<Module>,
    pub root: Option<ValueId>,
    pub sql: Option<String>,
    pub report: Option<MigrationReport>,
    pub direct: bool,
}

/// 无元数据版本（等价于 `prepare(..., None, ...)`）。
pub fn prepare(
    sql: &str,
    source: SqlDialect,
    mode: Mode,
    policy: MigrationPolicy,
) -> Result<Prepared> {
    prepare_with_meta(sql, source, None, mode, policy)
}

/// 完整入口。
pub fn prepare_with_meta(
    sql: &str,
    source: SqlDialect,
    meta: Option<&dyn MetaProvider>,
    mode: Mode,
    policy: MigrationPolicy,
) -> Result<Prepared> {
    match mode {
        Mode::Frontend => {
            let (module, root) = lower(sql, source, meta)?;
            Ok(Prepared {
                module: Some(module),
                root: Some(root),
                sql: None,
                report: None,
                direct: false,
            })
        }
        Mode::Gateway { target } => {
            // 同方言：方言 IR/AST 上直接还原（MLIR 语义：不跨方言就不 lower）。
            if target_dialect(&target) == source_name(source) {
                return Ok(Prepared {
                    module: None,
                    root: None,
                    sql: Some(direct_restore(sql, source)?),
                    report: None,
                    direct: true,
                });
            }
            let (module, root) = lower(sql, source, meta)?;
            let out = emit_target_sql(&module, root, &target, policy).map_err(|e| {
                SqlError::new("0A000", format!("cannot emit for target `{target}`: {e}"))
            })?;
            Ok(Prepared {
                module: Some(module),
                root: Some(root),
                sql: Some(out.sql),
                report: Some(out.report),
                direct: false,
            })
        }
    }
}

fn source_name(source: SqlDialect) -> &'static str {
    match source {
        SqlDialect::Sqlite => "sqlite",
        SqlDialect::Pg => "pg",
        SqlDialect::MySql => "mysql",
    }
}

fn target_dialect(target: &str) -> &str {
    target
        .split(['-', '_'])
        .next()
        .unwrap_or(target)
}

/// 同方言直接还原：当前仅 SQLite（sltAST → SQL）。
fn direct_restore(sql: &str, source: SqlDialect) -> Result<String> {
    match source {
        SqlDialect::Sqlite => {
            let batch = dendro_parse::dialect::slt::parse(sql)
                .map_err(|e| SqlError::syntax(format!("SQLite parse error: {e}")))?;
            Ok(dendro_parse::dialect::slt::unparse::unparse_batch(&batch))
        }
        SqlDialect::Pg => Err(SqlError::not_supported(
            "PG same-dialect restore pending (dendro-parse P1)",
        )),
        SqlDialect::MySql => Err(SqlError::not_supported(
            "MySQL same-dialect restore pending (dendro-parse P2)",
        )),
    }
}

fn lower(
    sql: &str,
    source: SqlDialect,
    meta: Option<&dyn MetaProvider>,
) -> Result<(Module, ValueId)> {
    match source {
        SqlDialect::Sqlite => match meta {
            Some(meta) => {
                dendro_parse::lowering::sqlite::parse_sqlite_to_ssa_with_meta(sql, meta)
                    .map_err(|msg| SqlError::new("0A000", msg))
            }
            None => dendro_parse::lowering::sqlite::parse_sqlite_to_ssa(sql)
                .map_err(|msg| SqlError::new("0A000", msg)),
        },
        SqlDialect::Pg => Err(SqlError::not_supported(
            "PG lowering pending (dendro-parse P1); use sqlite source for now",
        )),
        SqlDialect::MySql => Err(SqlError::not_supported(
            "MySQL lowering pending (dendro-parse P2); use sqlite source for now",
        )),
    }
}
