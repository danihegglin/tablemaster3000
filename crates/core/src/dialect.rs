use crate::config::DbKind;
use crate::driver::TableRef;

/// The SQL-text differences between databases that the UI needs when it
/// generates statements on the user's behalf (opening a table, saving edits).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dialect {
    pub kind: DbKind,
}

impl Dialect {
    pub fn new(kind: DbKind) -> Self {
        Self { kind }
    }

    pub fn quote_ident(&self, ident: &str) -> String {
        match self.kind {
            DbKind::MySql => format!("`{}`", ident.replace('`', "``")),
            DbKind::Postgres | DbKind::Oracle => format!("\"{}\"", ident.replace('"', "\"\"")),
        }
    }

    pub fn quote_literal(&self, value: &str) -> String {
        match self.kind {
            // MySQL treats backslash as an escape character by default.
            DbKind::MySql => format!("'{}'", value.replace('\\', "\\\\").replace('\'', "''")),
            DbKind::Postgres | DbKind::Oracle => format!("'{}'", value.replace('\'', "''")),
        }
    }

    pub fn literal_or_null(&self, value: Option<&str>) -> String {
        match value {
            Some(v) => self.quote_literal(v),
            None => "NULL".to_string(),
        }
    }

    pub fn qualified(&self, table: &TableRef) -> String {
        if table.schema.is_empty() {
            self.quote_ident(&table.name)
        } else {
            format!("{}.{}", self.quote_ident(&table.schema), self.quote_ident(&table.name))
        }
    }

    pub fn select_all(&self, table: &TableRef) -> String {
        format!("SELECT * FROM {}", self.qualified(table))
    }

    /// The statement that makes `schema` the default for unqualified names in
    /// this session: the "current schema" of a schema-scoped tab.
    pub fn use_schema(&self, schema: &str) -> String {
        match self.kind {
            // Keep `public` after the schema so extension functions installed
            // there (uuid, pgcrypto, ...) still resolve.
            DbKind::Postgres if schema == "public" => "SET search_path TO \"public\"".to_string(),
            DbKind::Postgres => format!("SET search_path TO {}, \"public\"", self.quote_ident(schema)),
            // A MySQL "schema" is a database.
            DbKind::MySql => format!("USE {}", self.quote_ident(schema)),
            DbKind::Oracle => format!("ALTER SESSION SET CURRENT_SCHEMA = {}", self.quote_ident(schema)),
        }
    }

    /// Statements that open / close the transaction wrapped around saved edits.
    pub fn begin(&self) -> Option<&'static str> {
        match self.kind {
            DbKind::Postgres => Some("BEGIN"),
            DbKind::MySql => Some("START TRANSACTION"),
            // Oracle starts a transaction implicitly.
            DbKind::Oracle => None,
        }
    }

    pub fn commit(&self) -> &'static str {
        "COMMIT"
    }

    pub fn rollback(&self) -> &'static str {
        "ROLLBACK"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting() {
        let pg = Dialect::new(DbKind::Postgres);
        assert_eq!(pg.quote_ident("we\"ird"), "\"we\"\"ird\"");
        assert_eq!(pg.quote_literal("O'Brien\\"), "'O''Brien\\'");
        let my = Dialect::new(DbKind::MySql);
        assert_eq!(my.quote_ident("a`b"), "`a``b`");
        assert_eq!(my.quote_literal("O'Brien\\"), "'O''Brien\\\\'");
        let t = TableRef { schema: "public".into(), name: "users".into() };
        assert_eq!(pg.select_all(&t), "SELECT * FROM \"public\".\"users\"");
        assert_eq!(pg.use_schema("Sales"), "SET search_path TO \"Sales\", \"public\"");
        assert_eq!(pg.use_schema("public"), "SET search_path TO \"public\"");
        assert_eq!(my.use_schema("shop"), "USE `shop`");
        let ora = Dialect::new(DbKind::Oracle);
        assert_eq!(ora.use_schema("HR"), "ALTER SESSION SET CURRENT_SCHEMA = \"HR\"");
    }
}
