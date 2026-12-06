//! Keys and page encryption: the key types callers hand in, and the
//! AES-256-GCM seal every page carries.

pub(crate) mod keys;
pub(crate) mod page_crypto;
