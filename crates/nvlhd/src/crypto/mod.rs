//! Keys and page encryption: the key types callers hand in, password key
//! derivation, and the AES-256-GCM seal every page carries
//! ([`page_crypto`]).
//!
//! # Key hierarchy
//!
//! ```text
//! credential ──KDF, Kek::derive, or as given──► KEK (32 B)
//! KEK ──AES-256-GCM unwrap of the slot's `wrapped`──► vault_key (32 B)
//!
//! vault_key ──HKDF-SHA256(info = "nvlhd-page-v1" || epoch u32 LE)──► page_key[epoch]
//! vault_key ──HKDF-SHA256(info = "nvlhd-superblock")───────────────► sb_hmac_key
//! vault_key ──HKDF-SHA256(info = "nvlhd-app-key:" || context)──────► derive_key(context)
//! ```
//!
//! Every HKDF is RFC 5869 HKDF-SHA256 with no salt. The vault key is random
//! at creation and changes only in a rekeyed copy
//! ([`Backup::rekey`](crate::Backup::rekey)). Key slots wrap it
//! ([`crate::format::superblock`]); adding, replacing or removing a slot
//! rewraps the same key and re-encrypts nothing.
//!
//! # Threat model
//!
//! Someone with a copy of a password-protected (locked) container can see:
//!
//! - the magic, format version, feature flags (including `INCOMPLETE`) and
//!   `app_id`;
//! - every key slot's id and kind, each password slot's KDF name, costs and
//!   salt, each raw key or custom slot's tag, and the custom slots' public
//!   metadata;
//! - `container_uuid`, which is the same in every copy and so links them
//!   (a rekeyed copy gets a new one);
//! - `generation` and `key_epoch`, roughly how many superblock writes and
//!   writable opens the container has had, and `clean`;
//! - the file size, the index extent map (so the index's approximate size:
//!   it grows by at least 256 pages or an eighth of its capacity), and the
//!   embedded log extent;
//! - each page's plaintext epoch, so which writable session last wrote it,
//!   and which index pages were never written (all-zero trailer);
//! - while open for writing, the `-wal` part and its size, which follows the
//!   commits since the last checkpoint (about 16 MiB at most, cut back to
//!   4 MiB after each checkpoint).
//!
//! Without a credential, an attacker cannot read object ids, counts, kinds,
//! timestamps, stream sizes, tags, collections, metadata, stream contents,
//! application tables or settings. Page epochs and diffs between two copies
//! still reveal roughly how much changed and when. Any modification to the
//! superblock fails `auth`, and modifying, moving, truncating or splicing a
//! page between containers, positions, epochs or sidecars fails GCM
//! authentication with its 45-byte AAD.
//!
//! Not covered:
//!
//! - Rollback. Whoever can write the storage can put back an older copy of
//!   the whole file, or an older valid version of one page. A stream's
//!   `seal` catches an old page inside a stream on full reads,
//!   [`StreamRef::verify`](crate::StreamRef::verify) and in-order
//!   [`StreamReader`](crate::StreamReader) reads; range reads, positional
//!   reads and index pages are not covered, and nothing detects a whole-file
//!   rollback.
//! - Revocation by slot removal. An old copy of the file still opens with
//!   its old credentials, and anyone who has the vault key can read every
//!   page written later. Only a rekeyed copy cuts them off.
//! - Open (unprotected) containers. The vault key is in the superblock, so
//!   anyone with the file reads everything. Pages are still sealed and the
//!   superblock still authenticated, which catches accidental damage (torn
//!   writes, bit rot, misplaced pages) but not tampering: an attacker can
//!   reseal pages and recompute `auth`.

pub(crate) mod kdf;
pub(crate) mod keys;
pub(crate) mod page_crypto;
