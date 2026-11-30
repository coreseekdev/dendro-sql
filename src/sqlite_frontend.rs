//! SQLite lowering: `dendro-parse` sltAST → `dendro-ir` SSA.
//!
//! **C2=B 切换（2026-11-30）**：实现已迁入 `dendro-parse::lowering::sqlite`
//! （grammar-owned，无 sqlparser）。本模块仅做稳定 API re-export：
//! `dendro_sql::sqlite_frontend::parse_sqlite_to_ssa` 与
//! `dendro_parse::lowering::sqlite::parse_sqlite_to_ssa` 同一实现。
//!
//! 切换前以 `tests/sqlite_lowering_parity.rs` 做过 G0 差分：对
//! `tests/sqlite_frontend.rs` 全部 70 条样本，新旧实现产出的
//! `dendro-ir::Module` + root **完全相等**（非仅 Plan 等价）。
//! 切换后 `tests/sqlite_frontend.rs`（对 sqlparser legacy `build_plan` 的
//! 独立 oracle 差分）继续作为回归锚。

pub use dendro_parse::lowering::sqlite::parse_sqlite_to_ssa;
