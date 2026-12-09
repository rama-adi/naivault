//! Page encryption: every arena page and every sidecar page after the
//! sidecar header is AES-256-GCM encrypted on its own, with a fresh random
//! nonce on every write.
//!
//! # Page format
//!
//! ```text
//! 0                      4064        4076       4092             4096
//! | ciphertext (4064)    | nonce (12) | tag (16) | epoch (u32 LE) |
//! ```
//!
//! The AAD is 45 bytes:
//!
//! | Offset | Size | Field | Value |
//! | ---: | ---: | --- | --- |
//! | 0 | 16 | `container_uuid` | From the superblock |
//! | 16 | 1 | `domain` | [`Domain`]: 0 for the arena, 1 for a sidecar (log or journal) |
//! | 17 | 8 | `page_number` | `u64` LE: the physical page in the container, or the page index in the sidecar |
//! | 25 | 4 | `epoch` | `u32` LE, equal to the trailer's |
//! | 29 | 16 | `file_id` | All zero in the arena; the sidecar's random `sidecar_id` |
//!
//! Each page is sealed under `page_key[epoch]` ([`crate::crypto`]), where
//! `epoch` is the session's write epoch (the superblock's `key_epoch`,
//! incremented on every writable open). Opening a page reads `epoch` from
//! the trailer, derives and caches that epoch's key, and authenticates and
//! decrypts in place. Rotating the key per writable session bounds
//! random-nonce collisions per session rather than over the container's
//! lifetime.
//!
//! The AAD binds a page to its container, its position, its epoch, and for
//! a sidecar to one generation of that file: a page moved, copied from
//! another container, or replayed from an older log fails to open.
//!
//! An index page whose 32 trailer bytes are all zero ([`is_blank`]) was
//! never written and reads as 4096 zero bytes. A sealed page has a zero
//! tag with negligible probability. Stream pages are never blank.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use hkdf::Hkdf;
use rand::RngCore;
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, Tag, UnboundKey};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::error::{Error, Result};
use crate::format::codec::TagSink;

/// Bytes in one physical page of the file.
pub const PAGE_SIZE: usize = 4096;
pub const TRAILER_LEN: usize = 32;
/// Plaintext bytes each physical page carries.
pub const PAYLOAD_LEN: usize = PAGE_SIZE - TRAILER_LEN;
/// Bytes in a key: the vault key, a [`Kek`](crate::Kek).
pub const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;
pub(crate) const TAG_LEN: usize = 16;

pub(crate) type PageBuf = [u8; PAGE_SIZE];
pub(crate) type TrailerBuf = [u8; TRAILER_LEN];
pub(crate) type TagBuf = [u8; TAG_LEN];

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
    current: LessSafeKey,
    older: Mutex<HashMap<u32, Arc<LessSafeKey>>>,
}

impl PageCodec {
    pub(crate) fn new(uuid: [u8; 16], vault_key: &[u8; KEY_LEN], write_epoch: u32) -> Result<Self> {
        Ok(Self {
            uuid,
            current: page_key(vault_key, write_epoch)?,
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

    fn older_key(&self, epoch: u32) -> Result<Arc<LessSafeKey>> {
        let mut older = self.older.lock()?;
        if let Some(key) = older.get(&epoch) {
            return Ok(key.clone());
        }
        let key = Arc::new(page_key(&self.vault_key, epoch)?);
        older.insert(epoch, key.clone());
        Ok(key)
    }

    fn aad_template(&self, domain: Domain, epoch: u32, file_id: &[u8; 16]) -> [u8; 45] {
        let mut aad = [0_u8; 45];
        aad[..16].copy_from_slice(&self.uuid);
        aad[16] = domain as u8;
        aad[25..29].copy_from_slice(&epoch.to_le_bytes());
        aad[29..45].copy_from_slice(file_id);
        aad
    }

    /// Encrypts one page in place: `page[..PAYLOAD_LEN]`, filling the trailer
    /// and returning its 16-byte GCM tag.
    pub(crate) fn seal(
        &self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        page: &mut PageBuf,
    ) -> Result<TagBuf> {
        let mut rng = rand::thread_rng();
        let epoch = self.write_epoch;
        let mut aad = self.aad_template(domain, epoch, file_id);
        aad[17..25].copy_from_slice(&page_no.to_le_bytes());
        self.seal_one(&mut rng, &aad, page)
    }

    /// Copies `CHUNK_SIZE`-byte chunks from `data` into `pages` (zero-padding
    /// `CHUNK_SIZE..PAYLOAD_LEN`), seals each page while hot in L1 cache, and
    /// passes `(offset, tag)` to `on_tag`.
    pub(crate) fn seal_fixed_chunks_into<const CHUNK_SIZE: usize>(
        &self,
        domain: Domain,
        first_page: u64,
        file_id: &[u8; 16],
        data: &[u8],
        pages: &mut [PageBuf],
        mut on_tag: impl FnMut(usize, TagBuf),
    ) -> Result<()> {
        const { assert!(CHUNK_SIZE <= PAYLOAD_LEN) };
        debug_assert_eq!(data.len(), pages.len() * CHUNK_SIZE);
        let mut rng = rand::thread_rng();
        let mut aad = self.aad_template(domain, self.write_epoch, file_id);
        for (offset, (page, src)) in pages
            .iter_mut()
            .zip(data.as_chunks::<CHUNK_SIZE>().0)
            .enumerate()
        {
            page[..CHUNK_SIZE].copy_from_slice(src);
            if CHUNK_SIZE < PAYLOAD_LEN {
                page[CHUNK_SIZE..PAYLOAD_LEN].fill(0);
            }
            let page_no = first_page + offset as u64;
            aad[17..25].copy_from_slice(&page_no.to_le_bytes());
            let tag = self.seal_one(&mut rng, &aad, page)?;
            on_tag(offset, tag);
        }
        Ok(())
    }

    /// Copies `data` into `pages` (zero-padding the partial last page), seals
    /// each page while it is hot in L1 cache, and feeds each tag to `tags`.
    pub(crate) fn seal_payload_into(
        &self,
        domain: Domain,
        first: u64,
        file_id: &[u8; 16],
        data: &[u8],
        pages: &mut [PageBuf],
        tags: &mut dyn TagSink,
    ) -> Result<()> {
        debug_assert_eq!(pages.len(), data.len().div_ceil(PAYLOAD_LEN));
        let mut rng = rand::thread_rng();
        let mut aad = self.aad_template(domain, self.write_epoch, file_id);
        for (page_no, (page, chunk)) in
            (first..).zip(pages.iter_mut().zip(data.chunks(PAYLOAD_LEN)))
        {
            page[..chunk.len()].copy_from_slice(chunk);
            if chunk.len() < PAYLOAD_LEN {
                page[chunk.len()..PAYLOAD_LEN].fill(0);
            }
            aad[17..25].copy_from_slice(&page_no.to_le_bytes());
            let tag = self.seal_one(&mut rng, &aad, page)?;
            tags.add(&tag);
        }
        Ok(())
    }

    #[inline]
    fn seal_one(
        &self,
        rng: &mut impl RngCore,
        aad: &[u8; 45],
        page: &mut PageBuf,
    ) -> Result<TagBuf> {
        let mut nonce = [0_u8; NONCE_LEN];
        rng.fill_bytes(&mut nonce);
        let (payload, trailer) = page.split_at_mut(PAYLOAD_LEN);
        let tag = self
            .current
            .seal_in_place_separate_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad),
                payload,
            )
            .map_err(|_| Error::Crypto)?;
        let tag_bytes: TagBuf = tag.as_ref().try_into().map_err(|_| Error::Crypto)?;
        trailer[..NONCE_LEN].copy_from_slice(&nonce);
        trailer[NONCE_LEN..NONCE_LEN + TAG_LEN].copy_from_slice(&tag_bytes);
        trailer[NONCE_LEN + TAG_LEN..].copy_from_slice(&self.write_epoch.to_le_bytes());
        Ok(tag_bytes)
    }

    /// Authenticates and decrypts one page in place.
    pub(crate) fn open(
        &self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        page: &mut PageBuf,
    ) -> Result<()> {
        self.opener().open(domain, page_no, file_id, page)
    }

    /// Opens pages one at a time, borrowing the current epoch's key directly
    /// and caching the last older epoch's key across pages in a run.
    pub(crate) fn opener(&self) -> Opener<'_> {
        Opener {
            codec: self,
            last_older: None,
        }
    }
}

/// A page that failed to authenticate.
#[derive(Debug, Clone, Copy)]
pub(crate) struct PageFailed(pub u64);

pub(crate) struct Opener<'c> {
    codec: &'c PageCodec,
    last_older: Option<(u32, Arc<LessSafeKey>)>,
}

impl Opener<'_> {
    /// Authenticates and decrypts one page in place.
    pub(crate) fn open(
        &mut self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        page: &mut PageBuf,
    ) -> Result<()> {
        let (payload, trailer) = page.split_at_mut(PAYLOAD_LEN);
        let trailer: &TrailerBuf = (&*trailer).try_into().unwrap();
        self.open_split(domain, page_no, file_id, payload, trailer)
    }

    /// The same for a page read apart: its payload and its trailer.
    pub(crate) fn open_split(
        &mut self,
        domain: Domain,
        page_no: u64,
        file_id: &[u8; 16],
        payload: &mut [u8],
        trailer: &TrailerBuf,
    ) -> Result<()> {
        debug_assert_eq!(payload.len(), PAYLOAD_LEN);
        let nonce_bytes: [u8; NONCE_LEN] = trailer[..NONCE_LEN].try_into().unwrap();
        let tag_bytes: &[u8] = &trailer[NONCE_LEN..NONCE_LEN + TAG_LEN];
        let epoch = u32::from_le_bytes(trailer[NONCE_LEN + TAG_LEN..].try_into().unwrap());
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let tag = Tag::try_from(tag_bytes).map_err(|_| Error::Crypto)?;
        let key: &LessSafeKey = if epoch == self.codec.write_epoch {
            &self.codec.current
        } else {
            match &self.last_older {
                Some((last, _)) if *last == epoch => &self.last_older.as_ref().unwrap().1,
                _ => {
                    &self
                        .last_older
                        .insert((epoch, self.codec.older_key(epoch)?))
                        .1
                }
            }
        };
        let mut aad = self.codec.aad_template(domain, epoch, file_id);
        aad[17..25].copy_from_slice(&page_no.to_le_bytes());
        key.open_in_place_separate_tag(nonce, Aad::from(&aad), tag, payload, 0..)
            .map_err(|_| Error::Crypto)?;
        Ok(())
    }
}

/// The GCM tag in a page's trailer.
pub(crate) fn trailer_tag(trailer: &TrailerBuf) -> &TagBuf {
    (&trailer[NONCE_LEN..NONCE_LEN + TAG_LEN])
        .try_into()
        .unwrap()
}

/// The GCM tag in a physical page's trailer.
pub(crate) fn page_tag(page: &PageBuf) -> &TagBuf {
    (&page[PAYLOAD_LEN + NONCE_LEN..PAYLOAD_LEN + NONCE_LEN + TAG_LEN])
        .try_into()
        .unwrap()
}

/// Whether a physical page was never written: its trailer is all zero. A
/// sealed page always has a non-zero tag with overwhelming probability.
pub(crate) fn is_blank(page: &PageBuf) -> bool {
    page[PAYLOAD_LEN..].iter().all(|byte| *byte == 0)
}

fn page_key(vault_key: &[u8; KEY_LEN], epoch: u32) -> Result<LessSafeKey> {
    let mut info = [0_u8; 17];
    info[..13].copy_from_slice(b"nvlhd-page-v1");
    info[13..].copy_from_slice(&epoch.to_le_bytes());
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
        let mut page: PageBuf = [0_u8; PAGE_SIZE];
        page[..PAYLOAD_LEN].fill(0xab);
        codec
            .seal(Domain::Arena, 42, &ZERO_FILE_ID, &mut page)
            .unwrap();
        assert!(!is_blank(&page));
        assert_ne!(page[0], 0xab);
        let sealed = page;

        let mut copy = sealed;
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
            let mut copy = sealed;
            assert!(codec.open(domain, page_no, &file_id, &mut copy).is_err());
        }
        let other = PageCodec::new([8; 16], &[3; 32], 1).unwrap();
        let mut copy = sealed;
        assert!(
            other
                .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
                .is_err()
        );

        // A flipped bit anywhere fails.
        // Payload, nonce, tag and epoch.
        for at in [
            0,
            100,
            PAYLOAD_LEN - 1,
            PAYLOAD_LEN,
            PAYLOAD_LEN + 15,
            PAGE_SIZE - 4,
        ] {
            let mut copy = sealed;
            copy[at] ^= 1;
            assert!(
                codec
                    .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
                    .is_err()
            );
        }

        // Pages of an older epoch still open; nonces never repeat.
        let newer = codec_with_epoch(2);
        let mut copy = sealed;
        newer
            .open(Domain::Arena, 42, &ZERO_FILE_ID, &mut copy)
            .unwrap();
        let mut again: PageBuf = [0_u8; PAGE_SIZE];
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
