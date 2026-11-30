//! 网关构建块：解析 → 元数据改写 → IR →（网关）目标 SQL /（frontend）IR。

use dendro_ir::legalize::MigrationPolicy;
use dendro_sql::meta::{table_from_introspection, IntrospectColumn, IntrospectDialect, IntrospectIndex};
use dendro_sql::{
    prepare_with_meta, InMemoryCatalog, Mode, SqlDialect, TableName,
};

fn catalog() -> InMemoryCatalog {
    let cols = vec![
        IntrospectColumn {
            name: "id".into(),
            raw_type: "INTEGER".into(),
            nullable: false,
            default: None,
            primary_key: true,
            generated: false,
            collation: None,
        },
        IntrospectColumn {
            name: "name".into(),
            raw_type: "TEXT".into(),
            nullable: true,
            default: None,
            primary_key: false,
            generated: false,
            collation: None,
        },
    ];
    let idx = vec![IntrospectIndex {
        name: "users_name".into(),
        columns: vec!["name".into()],
        unique: false,
        method: "btree".into(),
    }];
    let mut cat = InMemoryCatalog::new(true);
    cat.put_table(table_from_introspection(
        TableName::simple("users"),
        IntrospectDialect::Sqlite,
        &cols,
        &idx,
    ));
    cat
}

#[test]
fn frontend_mode_returns_ir_only() {
    let cat = catalog();
    let p = prepare_with_meta(
        "SELECT DISTINCT id FROM users",
        SqlDialect::Sqlite,
        Some(&cat),
        Mode::Frontend,
        MigrationPolicy::default(),
    )
    .expect("frontend prepare");
    assert!(p.sql.is_none());
    assert!(p.report.is_none());
    assert!(p.module.ops.iter().all(|o| o.name != "std.distinct"));
}

#[test]
fn gateway_mode_emits_target_sql() {
    let cat = catalog();
    let p = prepare_with_meta(
        "SELECT DISTINCT id FROM users",
        SqlDialect::Sqlite,
        Some(&cat),
        Mode::Gateway { target: "sqlite-3.50".into() },
        MigrationPolicy::default(),
    )
    .expect("gateway prepare");
    let sql = p.sql.expect("emitted sql");
    assert!(sql.to_ascii_uppercase().contains("SELECT"), "{sql}");
    assert!(!sql.to_ascii_uppercase().contains("DISTINCT"), "DISTINCT should be eliminated: {sql}");
    assert!(p.report.is_some());
}

#[test]
fn unsupported_source_and_dml_are_explicit() {
    let cat = catalog();
    assert_eq!(
        prepare_with_meta(
            "SELECT 1",
            SqlDialect::Pg,
            Some(&cat),
            Mode::Frontend,
            MigrationPolicy::default(),
        )
        .unwrap_err()
        .state,
        "0A000"
    );
    // INSERT 尚不在 SQLite lowering 子集：显式拒绝，不静默。
    assert!(prepare_with_meta(
        "INSERT INTO users(id) VALUES (1)",
        SqlDialect::Sqlite,
        Some(&cat),
        Mode::Frontend,
        MigrationPolicy::default(),
    )
    .is_err());
}

#[test]
fn case_expression_is_emitted() {
    let cat = catalog();
    let p = prepare_with_meta(
        "SELECT CASE WHEN id > 0 THEN 1 ELSE 0 END FROM users",
        SqlDialect::Sqlite,
        Some(&cat),
        Mode::Gateway { target: "sqlite-3.50".into() },
        MigrationPolicy::default(),
    )
    .expect("gateway prepare CASE");
    let sql = p.sql.unwrap();
    assert!(sql.to_ascii_uppercase().contains("CASE"), "{sql}");
}
