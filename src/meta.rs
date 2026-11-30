//! 网关侧元数据入口（C4）：**统一复用 `dendro-parse::meta`**，不另建实现。
//!
//! - 纯契约：`dendro_ir::meta`（经 `dendro_sql::catalog` 已 re-export）；
//! - provider 实体：`dendro_parse::meta`（File YAML/TOML / Composite / introspect），
//!   本模块原样再导出，网关与 SQLite 嵌入式（parse）用同一份代码，避免漂移。
//!
//! ```no_run
//! use dendro_sql::meta::{load_path, CompositeCatalog};
//! # fn demo(base: std::sync::Arc<dyn dendro_sql::MetaProvider>) {
//! let ext = load_path("ext.yaml").unwrap();          // 文件扩展
//! let catalog = CompositeCatalog::new(base, ext);    // introspect + 文件
//! # let _ = catalog;
//! # }
//! ```

pub use dendro_parse::meta::*;
