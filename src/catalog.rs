//! Catalog IR：值类型、实体类型建模的元数据面（DESIGN-catalog-statement-ir.md §1/§4）。
//!
//! **S2 下沉（2026-11-30）**：实现已迁入 `dendro-ir::meta`（纯 serde，无 IO），
//! 使 `dendro-parse` 的解析层改写可直接依赖同一 `MetaProvider`/目录类型，
//! 而不必依赖 `dendro-sql`（避免 `dendro-parse → dendro-sql` 反向箭头）。
//!
//! 本模块保留稳定 API：`dendro_sql::catalog` / `dendro_sql::MetaProvider` 等
//! 均为 re-export，调用方零改动。

pub use dendro_ir::meta::*;
