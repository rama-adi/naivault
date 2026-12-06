//! Helpers for testing code that uses nvlhd (the `test-util` feature).

use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};

use crate::container::read::ReadOps;
use crate::container::{Container, Migration};
use crate::error::{Error, Result};
use crate::maintenance::check::CheckDepth;

/// An unprotected container in a fresh temporary folder, deleted when this
/// is dropped; from [`Container::temp`]. Derefs to the [`Container`].
pub struct TempContainer {
    // Declared first: the container closes before its folder goes.
    container: Option<Container>,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl TempContainer {
    pub(crate) fn new() -> Result<Self> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("test.nvlhd");
        let container = Container::options().unprotected().create(&path)?;
        Ok(Self {
            container: Some(container),
            path,
            _dir: dir,
        })
    }

    /// Where the container file is.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Closes the container and opens it again, e.g. to test what
    /// survives a reopen.
    ///
    /// # Errors
    /// Whatever closing or opening returns.
    pub fn reopen(&mut self) -> Result<()> {
        if let Some(container) = self.container.take() {
            container.close()?;
        }
        self.container = Some(Container::options().open(&self.path)?);
        Ok(())
    }
}

impl Deref for TempContainer {
    type Target = Container;

    fn deref(&self) -> &Container {
        self.container.as_ref().expect("open until dropped")
    }
}

impl DerefMut for TempContainer {
    fn deref_mut(&mut self) -> &mut Container {
        self.container.as_mut().expect("open until dropped")
    }
}

impl std::fmt::Debug for TempContainer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TempContainer")
            .field("path", &self.path)
            .finish()
    }
}

/// Runs `migrations` on a fresh container, runs them again (which must do
/// nothing), and checks the result: put it in a unit test so a broken or
/// non-idempotent migration fails in CI, not on a user's file.
///
/// ```
/// # #[cfg(feature = "test-util")] {
/// use nvlhd::Migration;
/// const MIGRATIONS: &[Migration] = &[Migration::new("albums", |tx| {
///     tx.raw_execute_batch("CREATE TABLE albums (id TEXT PRIMARY KEY)")
/// })];
/// nvlhd::testing::validate_migrations(MIGRATIONS).unwrap();
/// # }
/// ```
///
/// # Errors
/// The first failing step's error, [`Error::Invalid`] for duplicate names,
/// or [`Error::Corrupt`] if the result does not check clean.
pub fn validate_migrations(migrations: &[Migration]) -> Result<()> {
    let mut c = TempContainer::new()?;
    c.migrate(migrations)?;
    c.reopen()?;
    if c.migrate(migrations)? != 0 {
        return Err(Error::corrupt("migrations ran twice"));
    }
    let report = c.check(CheckDepth::Deep)?;
    if !report.is_clean() {
        return Err(Error::corrupt(format!("{:?}", report.problems)));
    }
    Ok(())
}
