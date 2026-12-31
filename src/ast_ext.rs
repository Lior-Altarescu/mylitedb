use super::*;

pub(crate) fn target_name(insert: &Insert) -> Result<&ObjectName> {
    match &insert.table {
        TableObject::TableName(n) => Ok(n),
        _ => Err("expected a table name".into()),
    }
}
pub(crate) fn column_names(names: &[ObjectName]) -> Result<Vec<Ident>> {
    names.iter().map(|n| single(n).cloned()).collect()
}
pub(crate) fn like_name(kind: &CreateTableLikeKind) -> &ObjectName {
    match kind {
        CreateTableLikeKind::Plain(t) | CreateTableLikeKind::Parenthesized(t) => &t.name,
    }
}
pub(crate) fn index_id(c: &IndexColumn) -> Option<&Ident> {
    match &c.column.expr {
        Expr::Identifier(id) => Some(id),
        _ => None,
    }
}
pub(crate) fn index_id_mut(c: &mut IndexColumn) -> Option<&mut Ident> {
    match &mut c.column.expr {
        Expr::Identifier(id) => Some(id),
        _ => None,
    }
}
fn option_key(key: &ObjectName) -> String {
    match key.to_string().to_ascii_uppercase().as_str() {
        "CHARSET" | "DEFAULT CHARACTER SET" | "CHARACTER SET" => "DEFAULT CHARSET".into(),
        "DEFAULT COLLATE" => "COLLATE".into(),
        other => other.into(),
    }
}
pub(crate) fn ddl_option(t: &CreateTable, name: &str) -> Option<String> {
    let CreateTableOptions::Plain(opts) = &t.table_options else {
        return None;
    };
    opts.iter().rev().find_map(|o| match o {
        SqlOption::NamedParenthesizedList(l) if l.key.value.eq_ignore_ascii_case(name) => {
            l.name.as_ref().map(|n| n.value.clone())
        }
        SqlOption::KeyValue { key, value } if option_key(key) == name => {
            Some(value.to_string().trim_matches(['\'', '"', '`']).to_owned())
        }
        _ => None,
    })
}
pub(crate) fn set_option(t: &mut CreateTable, name: &str, new: Option<String>) {
    if matches!(t.table_options, CreateTableOptions::None) {
        t.table_options = CreateTableOptions::Plain(vec![]);
    }
    if let CreateTableOptions::Plain(opts) = &mut t.table_options {
        opts.retain(|option| match option {
            SqlOption::KeyValue { key, .. } => option_key(key) != name,
            SqlOption::NamedParenthesizedList(list) => !list.key.value.eq_ignore_ascii_case(name),
            _ => true,
        });
        if let Some(v) = new {
            opts.push(SqlOption::KeyValue {
                key: Ident::new(name).into(),
                value: Expr::Identifier(Ident::new(v)),
            });
        }
    }
    // An empty Plain list emits a trailing space, changing the relay
    // definition when snapshots are parsed again after a restart.
    if matches!(&t.table_options,CreateTableOptions::Plain(opts) if opts.is_empty()) {
        t.table_options = CreateTableOptions::None;
    }
}
