//! Pure table-reference / privilege-bit walk.  Policy enforcement (owner,
//! ACL, view recursion) stays in `dendro-core`; this module only answers
//! "which tables does this statement touch, and with which bits?".

use std::ops::ControlFlow;

use sqlparser::ast::{
    Expr, GrantObjects, Grantee, GroupByExpr, JoinConstraint, OrderByKind, Query, SetExpr,
    Statement, TableFactor, UpdateTableFromKind, Visit, Visitor,
};

pub const PRIV_SELECT: u8 = 1;
pub const PRIV_INSERT: u8 = 2;
pub const PRIV_UPDATE: u8 = 4;
pub const PRIV_DELETE: u8 = 8;
pub const PRIV_ALL: u8 = PRIV_SELECT | PRIV_INSERT | PRIV_UPDATE | PRIV_DELETE;

/// Statement → [(table, required bits)].
pub fn required_privs(stmt: &Statement) -> Vec<(String, u8)> {
    let mut out = Vec::new();
    collect_stmt(stmt, &mut out);
    out
}

fn collect_stmt(stmt: &Statement, out: &mut Vec<(String, u8)>) {
    match stmt {
        Statement::Query(q) => query_tables(q, PRIV_SELECT, out),
        Statement::Insert(ins) => {
            if let sqlparser::ast::TableObject::TableName(name) = &ins.table {
                out.push((obj_name(name), PRIV_INSERT));
            }
            if let Some(src) = &ins.source {
                query_tables(src, PRIV_SELECT, out);
            }
        }
        Statement::Update(upd) => {
            factor_tables(&upd.table, PRIV_UPDATE, out);
            if let Some(sel) = &upd.selection {
                expr_tables(sel, PRIV_SELECT, out);
            }
            if let Some(from) = &upd.from {
                match from {
                    UpdateTableFromKind::BeforeSet(t)
                    | UpdateTableFromKind::AfterSet(t) => {
                        for twj in t {
                            factor_tables(twj, PRIV_SELECT, out);
                        }
                    }
                }
            }
        }
        Statement::Delete(del) => {
            for t in &del.tables {
                out.push((obj_name(t), PRIV_DELETE));
            }
            match &del.from {
                sqlparser::ast::FromTable::WithFromKeyword(from)
                | sqlparser::ast::FromTable::WithoutKeyword(from) => {
                    for twj in from {
                        factor_tables(twj, PRIV_DELETE, out);
                    }
                }
            }
            if let Some(using) = &del.using {
                for twj in using {
                    factor_tables(twj, PRIV_SELECT, out);
                }
            }
            if let Some(sel) = &del.selection {
                expr_tables(sel, PRIV_SELECT, out);
            }
        }
        Statement::Truncate(tr) => {
            for t in &tr.table_names {
                out.push((obj_name(&t.name), PRIV_DELETE));
            }
        }
        Statement::CreateView(cv) => query_tables(&cv.query, PRIV_SELECT, out),
        // CREATE TABLE ... AS SELECT：读源表
        Statement::CreateTable(ct) => {
            if let Some(q) = &ct.query {
                query_tables(q, PRIV_SELECT, out);
            }
        }
        // MERGE：目标可能 INSERT/UPDATE/DELETE；USING 源为读
        Statement::Merge(m) => {
            factor_tables_merge(&m.table, PRIV_INSERT | PRIV_UPDATE | PRIV_DELETE, out);
            factor_tables_merge(&m.source, PRIV_SELECT, out);
        }
        // COPY TO 读源；COPY FROM 写目标表（sqlparser 把目标放在 source）
        Statement::Copy { source, to, .. } => match (source, to) {
            (sqlparser::ast::CopySource::Table { table_name, .. }, true) => {
                out.push((obj_name(table_name), PRIV_SELECT));
            }
            (sqlparser::ast::CopySource::Query(q), true) => {
                query_tables(q, PRIV_SELECT, out);
            }
            (sqlparser::ast::CopySource::Table { table_name, .. }, false) => {
                out.push((obj_name(table_name), PRIV_INSERT));
            }
            (sqlparser::ast::CopySource::Query(q), false) => {
                query_tables(q, PRIV_SELECT, out);
            }
        },
        Statement::Explain { statement, .. } => collect_stmt(statement, out),
        _ => {}
    }
}

pub fn obj_name(n: &sqlparser::ast::ObjectName) -> String {
    n.0.iter()
        .filter_map(|p| p.as_ident().map(|i| i.value.clone()))
        .collect::<Vec<_>>()
        .join(".")
        .to_ascii_lowercase()
}

fn query_tables(q: &Query, bits: u8, out: &mut Vec<(String, u8)>) {
    // 可写 CTE：WITH x AS (INSERT/UPDATE/DELETE/MERGE …) 的体也要走语句语义。
    if let Some(with) = &q.with {
        for cte in &with.cte_tables {
            query_tables(&cte.query, PRIV_SELECT, out);
        }
    }
    setexpr_tables(&q.body, bits, out);
    if let Some(ob) = &q.order_by {
        if let OrderByKind::Expressions(exprs) = &ob.kind {
            for o in exprs {
                expr_tables(&o.expr, PRIV_SELECT, out);
            }
        }
    }
}

fn setexpr_tables(se: &SetExpr, bits: u8, out: &mut Vec<(String, u8)>) {
    match se {
        SetExpr::Select(sel) => {
            for twj in &sel.from {
                factor_tables(twj, bits, out);
            }
            for item in &sel.projection {
                if let Some(e) = projection_expr(item) {
                    expr_tables(e, PRIV_SELECT, out);
                }
            }
            if let Some(sel_expr) = &sel.selection {
                expr_tables(sel_expr, PRIV_SELECT, out);
            }
            if let GroupByExpr::Expressions(exprs, _) = &sel.group_by {
                for e in exprs {
                    expr_tables(e, PRIV_SELECT, out);
                }
            }
            if let Some(having) = &sel.having {
                expr_tables(having, PRIV_SELECT, out);
            }
        }
        SetExpr::SetOperation { left, right, .. } => {
            setexpr_tables(left, bits, out);
            setexpr_tables(right, bits, out);
        }
        SetExpr::Query(inner) => query_tables(inner, bits, out),
        // 可写 CTE / 子查询内 DML（sqlparser 以 SetExpr 包裹 Statement）
        SetExpr::Insert(stmt) | SetExpr::Update(stmt) | SetExpr::Delete(stmt) | SetExpr::Merge(stmt) => {
            collect_stmt(stmt, out);
        }
        _ => {}
    }
}

fn factor_tables(twj: &sqlparser::ast::TableWithJoins, bits: u8, out: &mut Vec<(String, u8)>) {
    factor_table(&twj.relation, bits, out);
    for j in &twj.joins {
        factor_table(&j.relation, bits, out);
        if let Some(JoinConstraint::On(e)) = join_constraint(&j.join_operator) {
            expr_tables(e, PRIV_SELECT, out);
        }
    }
}

fn join_constraint(op: &sqlparser::ast::JoinOperator) -> Option<&JoinConstraint> {
    use sqlparser::ast::JoinOperator::*;
    match op {
        Join(c)
        | Inner(c)
        | Left(c)
        | LeftOuter(c)
        | Right(c)
        | RightOuter(c)
        | FullOuter(c)
        | CrossJoin(c)
        | Semi(c)
        | LeftSemi(c)
        | RightSemi(c)
        | Anti(c)
        | LeftAnti(c)
        | RightAnti(c)
        | StraightJoin(c) => Some(c),
        AsOf { constraint, .. } => Some(constraint),
        _ => None,
    }
}

fn projection_expr(item: &sqlparser::ast::SelectItem) -> Option<&Expr> {
    use sqlparser::ast::SelectItem::*;
    match item {
        UnnamedExpr(e) | ExprWithAlias { expr: e, .. } => Some(e),
        _ => None,
    }
}

/// 表达式内子查询（EXISTS / IN (SELECT …) / 标量子查询）里的表引用。
/// 用 sqlparser visitor 兜底所有 Expr 变体（重复计入不影响按表 OR 合并）。
fn expr_tables(expr: &Expr, bits: u8, out: &mut Vec<(String, u8)>) {
    struct V<'a> {
        bits: u8,
        out: &'a mut Vec<(String, u8)>,
    }
    impl Visitor for V<'_> {
        type Break = ();
        fn pre_visit_query(&mut self, q: &Query) -> ControlFlow<()> {
            query_tables(q, self.bits, self.out);
            ControlFlow::Continue(())
        }
    }
    let _ = expr.visit(&mut V { bits, out });
}

fn factor_tables_merge(tf: &TableFactor, bits: u8, out: &mut Vec<(String, u8)>) {
    factor_table(tf, bits, out);
}

fn factor_table(tf: &TableFactor, bits: u8, out: &mut Vec<(String, u8)>) {
    match tf {
        TableFactor::Table { name, .. } => out.push((obj_name(name), bits)),
        TableFactor::Derived { subquery, .. } => query_tables(subquery, bits, out),
        _ => {}
    }
}

/// Re-exported for callers that need the grantee spelling.
pub fn grantee_obj_name(n: &sqlparser::ast::ObjectName) -> String {
    obj_name(n)
}

/// Not used by the pure API yet; kept here so the core's grant parser can
/// share the same identifier rules in a later phase.
pub fn grant_targets(objs: &Option<GrantObjects>) -> Option<Vec<String>> {
    match objs {
        Some(GrantObjects::Tables(names)) => Some(names.iter().map(obj_name).collect()),
        _ => None,
    }
}

pub fn grantee_name(g: &Grantee) -> Option<String> {
    match &g.name {
        Some(sqlparser::ast::GranteeName::ObjectName(n)) => Some(obj_name(n)),
        _ => None,
    }
}
