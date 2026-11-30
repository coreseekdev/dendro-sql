//! 网关复用 `dendro_parse::meta` provider 的端到端测试（C4）。
//! 目标：同一份 provider 代码同时服务 SQLite 嵌入式（parse）与网关（sql）。

use std::sync::Arc;

use dendro_sql::meta::{
    table_from_introspection, CompositeCatalog, FileFormat, IntrospectColumn, IntrospectDialect,
    IntrospectIndex,
};
use dendro_sql::{InMemoryCatalog, MetaProvider, TableName};

fn base_catalog() -> Arc<InMemoryCatalog> {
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
    let def = table_from_introspection(
        TableName::simple("users"),
        IntrospectDialect::Sqlite,
        &cols,
        &idx,
    );
    let mut cat = InMemoryCatalog::new(true);
    cat.put_table(def);
    Arc::new(cat)
}

const EXT_YAML: &str = r#"
dialect: sqlite
tables:
  - name: users
    columns:
      - { name: id, ty: INTEGER, nullable: false }
      - { name: name, ty: TEXT }
    primary_key: [id]
    ext_fields:
      - { name: tags, strategy: sidecar_jsonb, table: users_ext, json_path: [tags] }
"#;

#[test]
fn composite_merges_introspect_with_file_ext() {
    let ext = dendro_sql::meta::load_str("ext.yaml", EXT_YAML, FileFormat::Yaml).unwrap();
    let cat = CompositeCatalog::new(base_catalog(), ext);

    let t = cat.table(&TableName::simple("users")).unwrap().unwrap();
    // 结构来自 introspect（文件未覆盖列），扩展来自文件。
    assert_eq!(t.columns.len(), 2);
    assert_eq!(t.ext_fields.len(), 1);
    assert!(t.sources.iter().any(|s| s == "introspect:sqlite"));
    assert!(t.sources.iter().any(|s| s == "file:ext.yaml"));
    assert!(cat.epoch() > 0);
}

#[test]
fn gateway_and_parse_share_lowering_with_meta() {
    let ext = dendro_sql::meta::load_str("ext.yaml", EXT_YAML, FileFormat::Yaml).unwrap();
    let cat = CompositeCatalog::new(base_catalog(), ext);
    let (module, _root) = dendro_parse::lowering::sqlite::parse_sqlite_to_ssa_with_meta(
        "SELECT DISTINCT id FROM users",
        &cat,
    )
    .expect("lowering with composite catalog");
    assert!(
        !module.ops.iter().any(|op| op.name == "std.distinct"),
        "unique PK covered by projection should eliminate DISTINCT"
    );
}

#[test]
fn file_format_detection() {
    use std::path::Path;
    assert_eq!(FileFormat::from_path(Path::new("a.yaml")).unwrap(), FileFormat::Yaml);
    assert_eq!(FileFormat::from_path(Path::new("a.toml")).unwrap(), FileFormat::Toml);
    assert!(FileFormat::from_path(Path::new("a.json")).is_err());
}

#[test]
fn gateway_type_compatibility_is_explicit() {
    use dendro_sql::{compatible, Compatibility, SqlType};
    assert_eq!(compatible(&SqlType::Bool, "pg-16"), Compatibility::Exact);
    // DESIGN §5 的有损案例必须显式 Lossy，不得静默 Exact。
    assert!(matches!(
        compatible(
            &SqlType::Timestamp { instant: true, precision: None },
            "mysql-8.0"
        ),
        Compatibility::Lossy(_)
    ));
    assert!(matches!(
        compatible(&SqlType::Decimal { p: Some(38), s: Some(10) }, "sqlite-3.50"),
        Compatibility::Lossy(_)
    ));
    assert!(matches!(
        compatible(&SqlType::Bool, "oracle-23"),
        Compatibility::No(_)
    ));
}
