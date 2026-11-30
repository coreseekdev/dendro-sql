//! IR 单位 e2e：SQL → IR(SSA) → SQL → IR，比较两次 IR 解码出的 Plan。
//! 同方言不经过 AST 还原；以 IR 为操作单位（MLIR 语义）。

use dendro_ir::legalize::MigrationPolicy;
use dendro_sql::ssa_bridge::ssa_to_plan;
use dendro_sql::{emit_target_sql, prepare_with_meta, Mode, SqlDialect};

fn lower(sql: &str) -> (dendro_ir::Module, dendro_ir::ValueId) {
    let p = prepare_with_meta(
        sql,
        SqlDialect::Sqlite,
        None,
        Mode::Frontend,
        MigrationPolicy::default(),
    )
    .unwrap_or_else(|e| panic!("lower `{sql}`: {e}"));
    (p.module.unwrap(), p.root.unwrap())
}

fn emit(module: &dendro_ir::Module, root: dendro_ir::ValueId) -> String {
    emit_target_sql(module, root, "sqlite-3.50", MigrationPolicy::default())
        .unwrap_or_else(|e| panic!("emit: {e}"))
        .sql
}

fn roundtrip(sql: &str) {
    let (m1, r1) = lower(sql);
    let out = emit(&m1, r1);
    let (m2, r2) = lower(&out);
    let p1 = ssa_to_plan(&m1, r1).unwrap_or_else(|e| panic!("plan1 `{sql}`: {e}"));
    let p2 = ssa_to_plan(&m2, r2).unwrap_or_else(|e| panic!("plan2 `{out}`: {e}"));
    assert_eq!(p1, p2, "IR drift for `{sql}` -> `{out}`");
}

#[test]
fn select_shapes_roundtrip_through_ir() {
    for sql in [
        "SELECT * FROM t",
        "SELECT id, name FROM users WHERE id = 1",
        "SELECT id FROM t WHERE a = 1 AND b IS NULL",
        "SELECT id FROM t ORDER BY id DESC LIMIT 3 OFFSET 1",
        "SELECT k, count(*) FROM t GROUP BY k HAVING count(*) > 1",
        "SELECT DISTINCT id FROM t",
        "SELECT a.id, b.name FROM a JOIN b ON a.id = b.id",
        "SELECT CASE WHEN x > 0 THEN 1 ELSE 0 END FROM t",
        "SELECT CAST(x AS INTEGER) FROM t",
        "SELECT a + b * 2 FROM t",
        "SELECT abs(x) FROM t",
        "SELECT 's' FROM t WHERE x IN (1, 2, 3)",
    ] {
        roundtrip(sql);
    }
}
