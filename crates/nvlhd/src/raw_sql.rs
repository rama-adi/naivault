//! Raw SQL against the index for application tables (`raw_query`,
//! `raw_execute`, `raw_execute_batch`; `docs/architecture.md` §10). Reads may see
//! every table; writes may only touch application tables. An authorizer
//! enforces both while such a statement is prepared.

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Params, Row};

use crate::container::{Container, Tx};
use crate::error::{Error, Result};

/// Names only the crate may create, change or drop. DDL on application
/// tables writes `sqlite_schema` itself, which SQLite guards on its own.
fn container_table(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("nvlhd_")
}

/// Read-only statements: reads, selects and functions only.
fn authorize_read(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Read { .. }
        | AuthAction::Select
        | AuthAction::Function { .. }
        | AuthAction::Recursive => Authorization::Allow,
        _ => Authorization::Deny,
    }
}

/// Writes: anything on application tables, nothing on `nvlhd_*`, no
/// transaction control, attachments or setting pragmas.
fn authorize_write(ctx: AuthContext<'_>) -> Authorization {
    let deny = match ctx.action {
        AuthAction::Insert { table_name }
        | AuthAction::Delete { table_name }
        | AuthAction::Update { table_name, .. } => container_table(table_name),
        // SQLite itself guards `sqlite_*` names (and creates autoindexes
        // and `sqlite_sequence` under them), so only `nvlhd_*` is ours.
        AuthAction::CreateTable { table_name }
        | AuthAction::DropTable { table_name }
        | AuthAction::AlterTable { table_name, .. }
        | AuthAction::Analyze { table_name }
        | AuthAction::CreateVtable { table_name, .. }
        | AuthAction::DropVtable { table_name, .. } => container_table(table_name),
        AuthAction::CreateIndex {
            index_name,
            table_name,
        }
        | AuthAction::DropIndex {
            index_name,
            table_name,
        } => container_table(index_name) || container_table(table_name),
        AuthAction::CreateTrigger {
            trigger_name,
            table_name,
        }
        | AuthAction::DropTrigger {
            trigger_name,
            table_name,
        } => container_table(trigger_name) || container_table(table_name),
        AuthAction::CreateView { view_name } | AuthAction::DropView { view_name } => {
            container_table(view_name)
        }
        AuthAction::Reindex { index_name } => container_table(index_name),
        AuthAction::Pragma { pragma_value, .. } => pragma_value.is_some(),
        AuthAction::Transaction { .. }
        | AuthAction::Savepoint { .. }
        | AuthAction::Attach { .. }
        | AuthAction::Detach { .. } => true,
        AuthAction::CreateTempIndex { .. }
        | AuthAction::CreateTempTable { .. }
        | AuthAction::CreateTempTrigger { .. }
        | AuthAction::CreateTempView { .. }
        | AuthAction::DropTempIndex { .. }
        | AuthAction::DropTempTable { .. }
        | AuthAction::DropTempTrigger { .. }
        | AuthAction::DropTempView { .. } => false,
        AuthAction::Read { .. }
        | AuthAction::Select
        | AuthAction::Function { .. }
        | AuthAction::Recursive => false,
        _ => true,
    };
    if deny {
        Authorization::Deny
    } else {
        Authorization::Allow
    }
}

fn denied(error: rusqlite::Error, sql: &str) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::AuthorizationForStatementDenied =>
        {
            Error::Denied(sql.chars().take(120).collect())
        }
        _ => Error::Db(error),
    }
}

/// Restores the connection's authorizer to `None` even if preparing or
/// executing unwinds.
struct AuthorizerGuard<'c>(&'c rusqlite::Connection);

impl<'c> AuthorizerGuard<'c> {
    fn install(conn: &'c rusqlite::Connection, f: fn(AuthContext<'_>) -> Authorization) -> Self {
        conn.authorizer(Some(f));
        Self(conn)
    }
}

impl Drop for AuthorizerGuard<'_> {
    fn drop(&mut self) {
        self.0
            .authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
    }
}

impl Container {
    /// Runs a read-only query; `map` turns each row into a value.
    pub fn raw_query<T>(
        &self,
        sql: &str,
        params: impl Params,
        mut map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let conn = self.conn();
        let prepared = {
            let _guard = AuthorizerGuard::install(conn, authorize_read);
            conn.prepare(sql)
        };
        let mut stmt = prepared.map_err(|error| denied(error, sql))?;
        if !stmt.readonly() {
            return Err(Error::Denied(sql.chars().take(120).collect()));
        }
        let rows = stmt
            .query_map(params, |row| map(row))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }
}

impl Tx<'_> {
    /// Executes one statement that may write application tables.
    pub fn raw_execute(&mut self, sql: &str, params: impl Params) -> Result<usize> {
        let conn = self.conn();
        let prepared = {
            let _guard = AuthorizerGuard::install(conn, authorize_write);
            conn.prepare(sql)
        };
        let mut stmt = prepared.map_err(|error| denied(error, sql))?;
        Ok(stmt.execute(params)?)
    }

    /// Executes several `;`-separated statements (no parameters).
    pub fn raw_execute_batch(&mut self, sql: &str) -> Result<()> {
        let conn = self.conn();
        let result = {
            let _guard = AuthorizerGuard::install(conn, authorize_write);
            conn.execute_batch(sql)
        };
        result.map_err(|error| denied(error, sql))
    }

    /// A query inside the transaction, seeing its writes.
    pub fn raw_query<T>(
        &self,
        sql: &str,
        params: impl Params,
        map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        self.c.raw_query(sql, params, map)
    }
}
