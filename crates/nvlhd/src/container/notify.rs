//! Change notifications: what a commit changed, as a [`Commit`] sent to
//! every [`Container::subscribe`](crate::Container::subscribe) receiver.
//!
//! When at least one subscriber exists, a [`Tx`](crate::Tx) records its
//! changes and restores that record if a savepoint rolls back. After a
//! commit succeeds, [`Hub`](crate::container::shared::Hub) sends the
//! [`Commit`] to every receiver and drops any closed ones. With no
//! subscribers, transactions track nothing.

use std::collections::BTreeSet;

use rusqlite::{Connection, OptionalExtension, params};

use crate::error::Result;
use crate::ids::{ObjectId, ObjectIdBuf};

/// What one committed transaction changed, sent to every receiver from
/// [`Container::subscribe`](crate::Container::subscribe) or
/// [`Shared::subscribe`](crate::Shared::subscribe) after the commit
/// succeeds. Commits that change nothing (a compaction, an empty
/// transaction) send nothing.
///
/// Each object id appears in at most one of `created` and `deleted`. The
/// change lists (`streams`, `meta`, `links`) leave out objects that are in
/// either: a created object is new as a whole, a deleted one is gone. Every
/// list is sorted and holds each id once.
///
/// ```no_run
/// # use nvlhd::prelude::*;
/// # fn f(c: &Container) {
/// let commits = c.subscribe();
/// std::thread::spawn(move || {
///     for commit in commits {
///         for id in &commit.deleted {
///             println!("drop {id} from the gallery");
///         }
///         if commit.tags {
///             println!("refresh the tag sidebar");
///         }
///     }
/// });
/// # }
/// ```
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub struct Commit {
    /// Objects the transaction created (and did not delete again).
    pub created: Vec<ObjectIdBuf>,
    /// Objects the transaction deleted (that existed before it).
    pub deleted: Vec<ObjectIdBuf>,
    /// Existing objects with a stream written or deleted.
    pub streams: Vec<ObjectIdBuf>,
    /// Existing objects with a metadata blob put or deleted.
    pub meta: Vec<ObjectIdBuf>,
    /// Existing objects whose tag links or collection memberships changed.
    pub links: Vec<ObjectIdBuf>,
    /// Tags were created or deleted (links alone are in `links`).
    pub tags: bool,
    /// Collections were created, renamed or deleted (memberships alone
    /// are in `links`).
    pub collections: bool,
    /// Application settings changed ([`Tx::set_setting`](crate::Tx::set_setting),
    /// [`Tx::delete_setting`](crate::Tx::delete_setting)).
    pub settings: bool,
    /// A raw statement that may write the application's own tables ran
    /// ([`Tx::raw_execute`](crate::Tx::raw_execute) and friends, including
    /// migrations).
    pub app_tables: bool,
}

impl Commit {
    /// Whether the commit changed nothing this reports. Such commits are
    /// never sent.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.created.is_empty()
            && self.deleted.is_empty()
            && self.streams.is_empty()
            && self.meta.is_empty()
            && self.links.is_empty()
            && !self.tags
            && !self.collections
            && !self.settings
            && !self.app_tables
    }

    /// Whether the commit created, deleted or changed this object.
    #[must_use]
    pub fn touches(&self, id: &ObjectId) -> bool {
        [
            &self.created,
            &self.deleted,
            &self.streams,
            &self.meta,
            &self.links,
        ]
        .into_iter()
        .any(|list| list.binary_search_by(|probe| probe.as_id().cmp(id)).is_ok())
    }

    /// Every object the commit created, deleted or changed, each once, in
    /// id order.
    pub fn objects(&self) -> impl Iterator<Item = &ObjectId> {
        let all: BTreeSet<&ObjectId> = [
            &self.created,
            &self.deleted,
            &self.streams,
            &self.meta,
            &self.links,
        ]
        .into_iter()
        .flatten()
        .map(ObjectIdBuf::as_id)
        .collect();
        all.into_iter()
    }
}

/// What a transaction changed so far, kept only while someone subscribes.
#[derive(Debug, Clone, Default)]
pub(crate) struct ChangeSet {
    created: BTreeSet<ObjectIdBuf>,
    deleted: BTreeSet<ObjectIdBuf>,
    /// Streams are written by object key; resolved to ids on commit.
    stream_oids: BTreeSet<i64>,
    meta: BTreeSet<ObjectIdBuf>,
    links: BTreeSet<ObjectIdBuf>,
    pub(crate) tags: bool,
    pub(crate) collections: bool,
    pub(crate) settings: bool,
}

impl ChangeSet {
    pub(crate) fn created(&mut self, id: &ObjectId) {
        self.created.insert(id.to_owned());
    }

    pub(crate) fn deleted(&mut self, id: &ObjectId) {
        // Created and deleted in one transaction: it never existed for
        // anyone else.
        if !self.created.remove(id) {
            self.deleted.insert(id.to_owned());
        }
    }

    pub(crate) fn stream(&mut self, oid: i64) {
        self.stream_oids.insert(oid);
    }

    pub(crate) fn meta(&mut self, id: &ObjectId) {
        if !self.meta.contains(id) {
            self.meta.insert(id.to_owned());
        }
    }

    pub(crate) fn links(&mut self, id: &ObjectId) {
        if !self.links.contains(id) {
            self.links.insert(id.to_owned());
        }
    }

    /// The [`Commit`] to send, read through the transaction's connection
    /// before it commits (stream keys still resolve to ids then).
    pub(crate) fn finish(self, conn: &Connection, app_tables: bool) -> Result<Commit> {
        let mut streams = BTreeSet::new();
        if !self.stream_oids.is_empty() {
            let mut stmt = conn.prepare_cached("SELECT id FROM nvlhd_objects WHERE oid = ?1")?;
            for oid in &self.stream_oids {
                // A deleted object no longer resolves; it is in `deleted`.
                if let Some(id) = stmt
                    .query_row(params![oid], |row| row.get::<_, ObjectIdBuf>(0))
                    .optional()?
                {
                    streams.insert(id);
                }
            }
        }
        let whole = |id: &ObjectIdBuf| !self.created.contains(id) && !self.deleted.contains(id);
        let changed = |set: BTreeSet<ObjectIdBuf>| set.into_iter().filter(whole).collect();
        Ok(Commit {
            streams: changed(streams),
            meta: changed(self.meta.clone()),
            links: changed(self.links.clone()),
            created: self.created.into_iter().collect(),
            deleted: self.deleted.into_iter().collect(),
            tags: self.tags,
            collections: self.collections,
            settings: self.settings,
            app_tables,
        })
    }
}
