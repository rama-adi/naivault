//! Page encryption (`docs/format.md` §3): every page after the superblock area is
//! AES-256-GCM encrypted on its own, with a fresh random nonce on every write
//! and the nonce, tag and key epoch stored in a 32-byte trailer.
//!
//! ```text
//! | ciphertext (4064) | nonce (12) | tag (16) | epoch (u32 LE) |
//! AAD = container_uuid || domain || page_number (u64 LE) || epoch (u32 LE) || file_id (16)
//! ```
//!
//! `file_id` is all zero for the container itself and the journal's random
//! id for the sidecar rollback journal, so a journal page cannot be replayed
//! from another journal.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hkdf::Hkdf;
use rand::RngCore;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Error, Result};

pub const PAGE_SIZE: usize = 4096;
pub const TRAILER_LEN: usize = 32;
/// Plaintext bytes each physical page carries.
pub const PAYLOAD_LEN: usize = PAGE_SIZE - TRAILER_LEN;
pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
const TAG_LEN: usize = 16;
const NONCE_AT: usize = PAYLOAD_LEN;
const TAG_AT: usize = NONCE_AT + NONCE_LEN;
const EPOCH_AT: usize = TAG_AT + TAG_LEN;

pub(crate) const ZERO_FILE_ID: [u8; 16] = [0; 16];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Domain {
    Arena = 0,
    Journal = 1,
}

/// Derives subkeys from the vault key and seals and opens pages.
pub(crate) struct PageCodec {
    uuid: [u8; 16],
    vault_key: Zeroizing<[u8; KEY_LEN]>,
    write_epoch: u32,
    current: Arc<LessSafeKey>,
    older: Mutex<HashMap<u32, Arc<LessSafeKey>>>,
}

impl PageCodec {
    pub(crate) fn new(uuid: [u8; 16], vault_key: &[u8; KEY_LEN], write_epoch: u32) -> Result<Self> {
        Ok(Self {
            uuid,
            current: Arc::new(page_key(vault_key, write_epoch)?),
            vault_key: Zeroizing::new(*vault_key),
            write_epoch,
            older: Mutex::new(HashMap::new()),
        })
    }

    pub(crate) fn vault_key(&self) -> &[u8; KEY_LEN] {
        &self.vault_key
    }

    pub(crate) fn uuid(&self) -> &[u8; 16] {
        &self.uuid
    }

    fn key_for(&self, epoch: u32) -> Result<Arc<LessSafeKey>> {
        if epoch == self.write_epoch {
            return Ok(self.current.clone());
        }
        let mut older = self.older.lock().map_err(|_| Error::Crypto)?;
        if let Some(key) = older.get(&epoch) {
            return Ok(key.clone());
        }
        let key = Arc::new(page_key(&self.vault_key, epoch)?);
        older.insert(epoch, key.clone());
        Ok(key)
    }

    fn aad(&self, domain: Domain, page_no: u64, epoch: u32, file_id: &[u8; 16]) -> [u8; 45] {
        let mut aad = [0_u8; 45];
        aad[..16].copy_from_slice(&self.uuid);
        aad[16] = domain as u8;
        aad[17..25].copy_from_slice(&page_no.to_le_bytes());
        aad[25..29].copy_from_slice(&epoch.to_le_bytes());
        aad[29..45].copy_from_slice(file_id);
        aad
    }

    /// Encrypts `page[..PAYLOAD_LEN]` in place and fills the trailer.
    pub(crate) fn seal(
        &self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        page: &mut [u8],
    ) -> Result<()> {
        debug_assert_eq!(page.len(), PAGE_SIZE);
        let mut nonce = [0_u8; NONCE_LEN];
        rand::thread_rng().fill_bytes(&mut nonce);
        let epoch = self.write_epoch;
        let aad = self.aad(domain, page_no, epoch, file_id);
        let tag = self
            .current
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(&aad),
                &mut page[..PAYLOAD_LEN],
            )
            .map_err(|_| Error::Crypto)?;
        page[NONCE_AT..TAG_AT].copy_from_slice(&nonce);
        page[TAG_AT..EPOCH_AT].copy_from_slice(tag.as_ref());
        page[EPOCH_AT..PAGE_SIZE].copy_from_slice(&epoch.to_le_bytes());
        Ok(())
    }

    /// Authenticates and decrypts `page[..PAYLOAD_LEN]` in place.
    pub(crate) fn open(
        &self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        page: &mut [u8],
    ) -> Result<()> {
        debug_assert_eq!(page.len(), PAGE_SIZE);
        let epoch = u32::from_le_bytes(page[EPOCH_AT..PAGE_SIZE].try_into().unwrap());
        let nonce =
            Nonce::try_assume_unique_for_key(&page[NONCE_AT..TAG_AT]).map_err(|_| Error::Crypto)?;
        let tag = Tag::try_from(&page[TAG_AT..EPOCH_AT]).map_err(|_| Error::Crypto)?;
        let aad = self.aad(domain, page_no, epoch, file_id);
        self.key_for(epoch)?
            .open_in_place_separate_tag(nonce, Aad::from(&aad), tag, &mut page[..PAYLOAD_LEN], 0..)
            .map_err(|_| Error::Crypto)?;
        Ok(())
    }
}

/// Whether a physical page was never written: its trailer is all zero. A
/// sealed page always has a non-zero tag with overwhelming probability.
pub(crate) fn is_blank(page: &[u8]) -> bool {
    page[NONCE_AT..PAGE_SIZE].iter().all(|byte| *byte == 0)
}

fn page_key(vault_key: &[u8; KEY_LEN], epoch: u32) -> Result<LessSafeKey> {
    let mut info = Vec::with_capacity(17);
    info.extend_from_slice(b"nvlhd-page-v1");
    info.extend_from_slice(&epoch.to_le_bytes());
    let mut okm = Zeroizing::new([0_u8; KEY_LEN]);
    hkdf(vault_key, &info, okm.as_mut())?;
    let key = UnboundKey::new(&AES_256_GCM, okm.as_ref()).map_err(|_| Error::Crypto)?;
    Ok(LessSafeKey::new(key))
}

pub(crate) fn hkdf(ikm: &[u8], info: &[u8], out: &mut [u8]) -> Result<()> {
    Hkdf::<Sha256>::new(None, ikm)
        .expand(info, out)
        .map_err(|_| Error::Crypto)
}

/// AES-256-GCM with a random nonce: `nonce (12) || ciphertext || tag (16)`,
/// the layout of a password key slot's wrapped vault key.
pub(crate) fn seal_blob(key: &[u8; KEY_LEN], plain: &[u8]) -> Result<Vec<u8>> {
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| Error::Crypto)?);
    let mut nonce = [0_u8; NONCE_LEN];
    rand::thread_rng().fill_bytes(&mut nonce);
    let mut out = Vec::with_capacity(NONCE_LEN + plain.len() + TAG_LEN);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(plain);
    let tag = key
        .seal_in_place_separate_tag(
            Nonce::assume_unique_for_key(nonce),
            Aad::empty(),
            &mut out[NONCE_LEN..],
        )
        .map_err(|_| Error::Crypto)?;
    out.extend_from_slice(tag.as_ref());
    Ok(out)
}

pub(crate) fn open_blob(key: &[u8; KEY_LEN], sealed: &[u8]) -> Result<Vec<u8>> {
    if sealed.len() < NONCE_LEN + TAG_LEN {
        return Err(Error::Crypto);
    }
    let key = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, key).map_err(|_| Error::Crypto)?);
    let nonce =
        Nonce::try_assume_unique_for_key(&sealed[..NONCE_LEN]).map_err(|_| Error::Crypto)?;
    let mut buffer = sealed.to_vec();
    let len = key
        .open_within(nonce, Aad::empty(), &mut buffer, NONCE_LEN..)
        .map_err(|_| Error::Crypto)?
        .len();
    buffer.truncate(len);
    Ok(buffer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn codec(epoch: u32) -> PageCodec {
        PageCodec::new([7; 16], &[3; 32], epoch).unwrap()
    }

    #[test]
    fn roundtrip_and_binding() {
        let codec = codec(1);
        let mut page = vec![0_u8; PAGE_SIZE];
        page[..PAYLOAD_LEN].fill(0xab);
        codec
            .seal(Domain::Arena, 42, &ZERO_FILE_ID, &mut page)
            .unwrap();
        assert!(!is_blank(&page));
        assert_ne!(page[0], 0xab);
        let sealed = page.clone();

        let mut copy = sealed.clone();
        codec
            .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
            .unwrap();
        assert!(copy[..PAYLOAD_LEN].iter().all(|b| *b == 0xab));

        // Another page number, domain, file id or container: refused.
        for (domain, page_no, file_id) in [
            (Domain::Arena, 43, ZERO_FILE_ID),
            (Domain::Journal, 42, ZERO_FILE_ID),
            (Domain::Arena, 42, [1; 16]),
        ] {
            let mut copy = sealed.clone();
            assert!(codec.open(domain, page_no, &file_id, &mut copy).is_err());
        }
        let other = PageCodec::new([8; 16], &[3; 32], 1).unwrap();
        let mut copy = sealed.clone();
        assert!(
            other
                .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
                .is_err()
        );

        // A flipped bit anywhere fails.
        for at in [0, 100, PAYLOAD_LEN - 1, NONCE_AT, TAG_AT + 3, EPOCH_AT] {
            let mut copy = sealed.clone();
            copy[at] ^= 1;
            assert!(
                codec
                    .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
                    .is_err()
            );
        }

        // Pages of an older epoch still open; nonces never repeat.
        let newer = codec_with_epoch(2);
        let mut copy = sealed.clone();
        newer
            .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
            .unwrap();
        let mut again = vec![0_u8; PAGE_SIZE];
        again[..PAYLOAD_LEN].fill(0xab);
        codec
            .seal(Domain::Arena, 42, &ZERO_FILE_ID, &mut again)
            .unwrap();
        assert_ne!(again, sealed);
    }

    fn codec_with_epoch(epoch: u32) -> PageCodec {
        codec(epoch)
    }

    #[test]
    fn blob_roundtrip() {
        let sealed = seal_blob(&[5; 32], &[9; 32]).unwrap();
        assert_eq!(sealed.len(), 60);
        assert_eq!(open_blob(&[5; 32], &sealed).unwrap(), vec![9; 32]);
        assert!(open_blob(&[6; 32], &sealed).is_err());
    }
}
