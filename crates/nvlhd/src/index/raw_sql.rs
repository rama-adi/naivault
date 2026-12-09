//! Raw SQL on the application's own tables in the index (`raw_query`,
//! `raw_execute`, `raw_execute_batch`, and the prepared forms). Neither
//! reads nor writes may touch the container's `nvlhd_*` tables, whose
//! layout is private: the typed API covers them. An authorizer, installed
//! for the duration of each prepare, enforces it:
//!
//! - Reads ([`authorize_read`]) allow `SELECT`, functions and recursive
//!   CTEs over application tables, and deny everything else, `PRAGMA`
//!   included.
//! - Writes ([`authorize_write`]) allow DML and DDL on application tables,
//!   indexes, triggers and views, temporary objects, and reading a
//!   `PRAGMA`. They deny anything on an `nvlhd_*` name, setting a
//!   `PRAGMA`, `BEGIN`/`COMMIT`/`SAVEPOINT`, and `ATTACH`/`DETACH`, with
//!   [`Error::Denied`].

use std::fmt;
use std::ops::ControlFlow;

use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::{Params, Row};

use crate::container::tx::Tx;
use crate::error::{Error, Result};

/// Names only the crate may create, change or drop. DDL on application
/// tables writes `sqlite_schema` itself, which SQLite guards on its own.
fn container_table(name: &str) -> bool {
    name.to_ascii_lowercase().starts_with("nvlhd_")
}

/// Read-only statements: reads of application tables, selects and
/// functions only.
fn authorize_read(ctx: AuthContext<'_>) -> Authorization {
    match ctx.action {
        AuthAction::Read { table_name, .. } if !container_table(table_name) => Authorization::Allow,
        AuthAction::Select | AuthAction::Function { .. } | AuthAction::Recursive => {
            Authorization::Allow
        }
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
        AuthAction::Read { table_name, .. } => container_table(table_name),
        AuthAction::Select | AuthAction::Function { .. } | AuthAction::Recursive => false,
        _ => true,
    };
    if deny {
        Authorization::Deny
    } else {
        Authorization::Allow
    }
}

/// The start of a statement, for errors and `Debug`.
fn excerpt(sql: &str) -> String {
    sql.chars().take(120).collect()
}

fn denied(error: rusqlite::Error, sql: &str) -> Error {
    match &error {
        rusqlite::Error::SqliteFailure(failure, _)
            if failure.code == rusqlite::ErrorCode::AuthorizationForStatementDenied =>
        {
            Error::Denied(excerpt(sql))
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

/// A read-only statement prepared once, to run many times: from
/// [`ReadOps::prepare_raw_query`](crate::ReadOps::prepare_raw_query).
pub struct RawQuery<'c> {
    stmt: rusqlite::Statement<'c>,
    sql: String,
}

impl fmt::Debug for RawQuery<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawQuery").field("sql", &self.sql).finish()
    }
}

impl RawQuery<'_> {
    /// Every row, each turned into a value by `map`.
    ///
    /// # Errors
    ///
    /// An index error, including one `map` returns.
    pub fn query<T>(
        &mut self,
        params: impl Params,
        mut map: impl FnMut(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Vec<T>> {
        let rows = self
            .stmt
            .query_map(params, |row| map(row))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    /// The first row, if any.
    ///
    /// # Errors
    ///
    /// As for [`Self::query`].
    pub fn query_first<T>(
        &mut self,
        params: impl Params,
        map: impl FnOnce(&Row<'_>) -> rusqlite::Result<T>,
    ) -> Result<Option<T>> {
        let mut rows = self.stmt.query(params)?;
        Ok(rows.next()?.map(map).transpose()?)
    }

    /// Hands each row to `each` as it is read, without collecting them,
    /// until the rows run out or `each` returns [`ControlFlow::Break`].
    ///
    /// # Errors
    ///
    /// An index error, or whatever `each` returns.
    pub fn each(
        &mut self,
        params: impl Params,
        mut each: impl FnMut(&Row<'_>) -> Result<ControlFlow<()>>,
    ) -> Result<()> {
        let mut rows = self.stmt.query(params)?;
        while let Some(row) = rows.next()? {
            if each(row)?.is_break() {
                break;
            }
        }
        Ok(())
    }
}

/// A statement that may write application tables, prepared once to run
/// many times: from [`Tx::prepare_raw_execute`].
pub struct RawExec<'c> {
    stmt: rusqlite::Statement<'c>,
    sql: String,
}

impl fmt::Debug for RawExec<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RawExec").field("sql", &self.sql).finish()
    }
}

impl RawExec<'_> {
    /// Runs it; returns how many rows changed.
    ///
    /// # Errors
    ///
    /// An index error, e.g. a constraint the row breaks.
    pub fn execute(&mut self, params: impl Params) -> Result<usize> {
        Ok(self.stmt.execute(params)?)
    }
}

pub(crate) fn prepare_read<'c>(conn: &'c rusqlite::Connection, sql: &str) -> Result<RawQuery<'c>> {
    let prepared = {
        let _guard = AuthorizerGuard::install(conn, authorize_read);
        conn.prepare(sql)
    };
    let stmt = prepared.map_err(|error| denied(error, sql))?;
    if !stmt.readonly() {
        return Err(Error::Denied(excerpt(sql)));
    }
    Ok(RawQuery {
        stmt,
        sql: excerpt(sql),
    })
}

impl<'c> Tx<'c> {
    /// Prepares a statement that may write application tables once, to run
    /// many times in this transaction. Subscribers see
    /// [`Commit::app_tables`](crate::Commit::app_tables) for any transaction
    /// that prepared a writing statement.
    ///
    /// # Errors
    ///
    /// [`Error::Denied`] if `sql` touches the container's own tables or
    /// does something else raw SQL may not; an index error if it does not
    /// prepare.
    pub fn prepare_raw_execute(&self, sql: &str) -> Result<RawExec<'c>> {
        let conn = self.conn();
        let prepared = {
            let _guard = AuthorizerGuard::install(conn, authorize_write);
            conn.prepare(sql)
        };
        let stmt = prepared.map_err(|error| denied(error, sql))?;
        if !stmt.readonly() {
            self.wrote_app_tables();
        }
        Ok(RawExec {
            stmt,
            sql: excerpt(sql),
        })
    }

    /// Runs one statement that may write application tables (including
    /// creating them); returns how many rows changed.
    ///
    /// # Errors
    ///
    /// As for [`Self::prepare_raw_execute`] and [`RawExec::execute`].
    pub fn raw_execute(&mut self, sql: &str, params: impl Params) -> Result<usize> {
        self.prepare_raw_execute(sql)?.execute(params)
    }

    /// Runs several `;`-separated statements without parameters, e.g. a
    /// migration's DDL.
    ///
    /// # Errors
    ///
    /// [`Error::Denied`] as for [`Self::prepare_raw_execute`]; an index
    /// error from any statement (the ones before it stay applied within
    /// the transaction).
    pub fn raw_execute_batch(&mut self, sql: &str) -> Result<()> {
        let conn = self.conn();
        let result = {
            let _guard = AuthorizerGuard::install(conn, authorize_write);
            conn.execute_batch(sql)
        };
        self.wrote_app_tables();
        result.map_err(|error| denied(error, sql))
    }
}
