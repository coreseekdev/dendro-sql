# DEVIATIONS（S0a/S0b wire 下沉；诚实记录与已知偏差）

> 原则：**绝不静默有损 / 绝不假装绿**。下列为本次迁移的有意偏差 + 未完成项 + 阻塞。

## S0b 范围

**已做（dendro-sql repo，分支 `s0b-wire-into-sql`，原子）**
1. `crates/dendro-pgwire` + `crates/dendro-mywire` 从 monorepo `coreseekdev/dendro` master
   **原样 copy-in** → `dendro-sql/crates/`；workspace `members` 加入；**不删原 monorepo crate**。
2. **重指向 + 统一类型身份（wire member 侧）**：
   - `dendro_core::engine::WireSession → dendro_sql::wire::WireSession`；
   - `dendro_core::types::{Output,SqlValue,ColType,ColumnMeta,RecordSet} → dendro_sql::wire::*`；
   - `dendro_core::engine::PrepareMeta → dendro_sql::wire::PreparedMeta`；
   - `dendro_core::error::SqlError → dendro_sql::SqlError`（SQLSTATE 不变）；
   - `dendro_core::sql::SqlDialect → dendro_sql::SqlDialect`（Pg/MySql/Sqlite）；
   - member **只依赖 dendro-sql，不依赖 dendro-core**。
3. **`wire::SqlValue` 扩展** `Int32/Date32/TimestampMs`；`format_f64/format_date/format_ts_ms/
   civil_from_days/days_from_civil` + `SqlValue::format_text` **下沉**；`ColType::pg_oid/typlen/type_name`；
   `RecordSet::text_rows/total_rows/empty`（纯 Rust，无 Arrow）。
4. **`ConnGuard`/`ConnSession` 下沉**到 dendro-sql wire（S-3 原子 RMW + 53300 + `rejected` +
   `max==0` 不限 + panic 安全 Drop）。
5. **`serve(...) → 泛型 session factory`**：`SessionFactory = Arc<dyn Fn()->Box<dyn WireSession>+Send+Sync>`；
   **不依赖 dendro-core `Database`**。mywire 保留 `serve_with`/`serve_listener`。

**dendro-core（monorepo，分支 `s0b-wire-into-sql`，未删原 crate）**
6. 加 `dendro-sql` 依赖（git branch `s0b-wire-into-sql`）；**纯度不冲突**（dendro-sql 不依赖 dendro-core，无环）。
7. `pub use dendro_sql::wire::WireSession;` re-export + **保留 `impl WireSession for Session`**。
8. `dendro_core::error::SqlError → dendro_sql::SqlError`（re-export；同构）；`Result<T>` 别名不变。
9. `ConnGuard`/`ConnSession → dendro_sql::wire::*` re-export。
10. **转换边界 `crate::wire_conv`**：`impl WireSession for Session` 把 dendro-core 内部
    `Output`/`RecordSet`(**Arrow**)/`SqlValue`/`ColType`/`ColumnMeta`/`PrepareMeta` 适配到 wire 类型；
    `SqlDialect` ↔ `dendro_sql::SqlDialect`；`exec_prepared` 参数 wire→core。
11. **dendro-server**：依赖新 member（dendro-sql repo `dendro-pgwire`/`dendro-mywire`）；
    pgwire `serve_listener`→session factory；`conn_guard` 类型经 dendro-core re-export 兼容。

## 仍缺 / 未完成（如实）

- **Arrow 统一未完成**：dendro-core `RecordSet` 仍是 **Arrow 批 + direct_rows**；wire `RecordSet` 纯 Rust；
  目前**互转**（`typed_rows()`），**未**把 dendro-core 改为纯 Rust 行集。`direct_rows`/Arrow-null/空串边界
  仍沿用 dendro-core `text_rows` 原口径 + wire `format_text`；**未逐字节验证 PART B**。
- **`dendro_core::types::*` 未整体 re-point**：dendro-core 仍保留自己的 `SqlValue`/`ColType`/
  `ColumnMeta`/`Output`/`RecordSet`；要求的 `dendro_core::types::X → dendro_sql::X` 在 **wire member** 侧完成，
  dendro-core 侧用转换适配（不冲突）。`SqlDialect` 未 re-point dendro-core `profile()`/`DialectProfile`
  （两仓 `DialectProfile` 同构但 trait 归属不同；`set_dialect` 转换）。
- **`PrepareMeta` vs `PreparedMeta`**：dendro-core `PrepareMeta` 保留；wire `PreparedMeta`；转换 `prepare_meta_to_wire`。
- **`Database` 未下沉**：`serve` 改 factory；dendro-core `Database` 不变；不依赖 dendro-core。
- **原 crate 未删 / 未重定向**：monorepo `crates/dendro-pgwire`/`dendro-mywire` 仍在；**不删原**；
  删除/重定向 + **WS9** 单独。dendro-server 同名 `dendro-pgwire` 路径 crate + git member 可能**重名冲突**（见阻塞）。
- **C1 非 C2**：wire member 无业务逻辑；`emit_target_sql`/mode1/2 不在本次。
- **`cargo check -p dendro-sql-wire*`**：本仓无此包名；实际 `dendro-pgwire`/`dendro-mywire`；
  等价 `cargo check -p dendro-pgwire -p dendro-mywire`。（命名差异如实。）

## ConnGuard/ConnSession 保真记录（不静默）

逐字保留 monorepo 装配行为，**包括原有双 `enter`**：
- pgwire：accept 线程 `g.enter()` 预检 + spawn 内 `ConnSession::enter`（其内部再 `guard.enter()`）；
- mywire：同。`ConnSession::enter` 返回 `Result`，装配层 `_cs` 绑定；Drop -1。
下沉后语义不变；**双计数/释放细节与原 monorepo 一致**（未顺手修 bug，避免静默改行为）；
`ConnGuard::enter` 用 `fetch_update`（原子 RMW）；`ConnSession` Drop 在 panic 展开时仍 `exit()`。

## 阻塞 / 未验证（如实）

- **1G `ulimit -v 1048576` + `CARGO_BUILD_JOBS=1` 下 `sqlparser v0.62` 编译 OOM**
  （`memory allocation failed`）。**原始 dendro-sql `main` 同样失败**（已核）；按纪律**不抬上限**、
  记阻塞。因此**纪律下 1G 绿灯未取得**；另**明确标注一次不加 ulimit 的补充验证**只为核代码正确性，
  **不计作纪律下绿**。`dendro-sql` `cargo tree`/`cargo test`（180）+ member 测试在该补充验证下绿。
- **monorepo dendro-core/dendro-server 未完整构建验证**：改动已落，但未在此环境 `cargo check -p dendro-core`/
  `-p dendro-server`（1G sqlparser/arrow + 跨仓 git 依赖需先 push dendro-sql branch；同名冲突）。
- **push**：见提交记录；SSH `git@github.com` nzinfo；push 失败如实报告（不假装已推）。

## 协议奇偶（迁移前后）

- `#[test]` 计数与测试名一致：dendro-pgwire 67、dendro-mywire 39（orig vs migrated `diff` 空）。
- `#![deny(unsafe_code)]`（pgwire）保留；std::net+thread 保留；无新业务逻辑。
