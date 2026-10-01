//! Protocol v3 transport cryptography, shared by the server and the napi
//! client so both sides run exactly one implementation of every step.
//!
//! - Login is SPAKE2 (Ed25519 group, asymmetric identities): A is the client,
//!   B the server. The secret is the vault password, a pairing code, a paired
//!   device key, or empty for open vaults. The secret never crosses the wire.
//! - Both sides hash a transcript of everything the handshake exchanged and
//!   derive four independent keys from the SPAKE2 output with HKDF-SHA256,
//!   each under its own info label: one AES-256-GCM key per direction and one
//!   HMAC key per side for key confirmation.
//! - Every later request is one AES-256-GCM envelope. The nonce is a 4-byte
//!   direction prefix followed by the request's 64-bit counter, so nonces are
//!   unique per key and direction as long as counters are; the server's
//!   [`ReplayWindow`] accepts each counter at most once, and the response
//!   reuses its request's counter under the other key and prefix.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use ring::aead::{AES_256_GCM, Aad, LessSafeKey, Nonce, UnboundKey};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

/// SPAKE2 identity of every client.
pub const CLIENT_IDENTITY: &str = "naivault-client";
/// Nonce prefix of client-to-server envelopes.
pub const C2S_NONCE_PREFIX: [u8; 4] = [0, 0, 0, 1];
/// Nonce prefix of server-to-client envelopes.
pub const S2C_NONCE_PREFIX: [u8; 4] = [0, 0, 0, 2];
/// Counter reserved for the two payloads sealed during the handshake itself
/// (the device name the client sends, the device key the server returns).
/// Envelope counters start at 1.
pub const HANDSHAKE_COUNTER: u64 = 0;
pub const KEY_LEN: usize = 32;
pub const TAG_LEN: usize = 16;
/// Bytes of the big-endian counter that precedes every request envelope.
pub const COUNTER_LEN: usize = 8;
/// Counters a session accepts behind the highest one seen so far. Clients
/// run several requests at once, so envelopes may arrive out of order.
pub const REPLAY_WINDOW: u64 = 1024;

const TRANSCRIPT_LABEL: &[u8] = b"naivault v3 handshake transcript";
const OWNER_TRANSCRIPT_LABEL: &[u8] = b"naivault v3 owner session";
const INFO_C2S: &[u8] = b"naivault v3 key c2s";
const INFO_S2C: &[u8] = b"naivault v3 key s2c";
const INFO_CONFIRM_CLIENT: &[u8] = b"naivault v3 key confirm client";
const INFO_CONFIRM_SERVER: &[u8] = b"naivault v3 key confirm server";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    /// A SPAKE2 message was malformed (wrong length, side or point).
    BadMessage,
    /// The peer's key confirmation did not match: a different secret.
    WrongSecret,
    /// An envelope failed authentication, was too short, or reused a counter.
    BadEnvelope,
}

/// SPAKE2 identity of the server run `instance_id`.
pub fn server_identity(instance_id: &str) -> String {
    format!("naivault-server:{instance_id}")
}

/// Everything one handshake exchanged, hashed into the key schedule and the
/// key confirmation, so a party that saw anything different derives
/// different keys and fails confirmation.
pub struct Transcript<'a> {
    pub mode: &'a str,
    /// Empty unless the client logs in with a paired device key.
    pub device_id: &'a str,
    pub zstd: bool,
    pub instance_id: &'a str,
    pub session_id: &'a str,
    pub client_message: &'a [u8],
    pub server_message: &'a [u8],
}

impl Transcript<'_> {
    pub fn hash(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(TRANSCRIPT_LABEL);
        for part in [
            self.mode.as_bytes(),
            self.device_id.as_bytes(),
            &[u8::from(self.zstd)][..],
            CLIENT_IDENTITY.as_bytes(),
            server_identity(self.instance_id).as_bytes(),
            self.session_id.as_bytes(),
            self.client_message,
            self.server_message,
        ] {
            // Length prefixes keep the encoding unambiguous.
            hasher.update((part.len() as u32).to_be_bytes());
            hasher.update(part);
        }
        hasher.finalize().into()
    }
}

/// The four keys of one session. Zeroed on drop.
pub struct SessionKeys {
    pub c2s: Zeroizing<[u8; KEY_LEN]>,
    pub s2c: Zeroizing<[u8; KEY_LEN]>,
    pub confirm_client: Zeroizing<[u8; KEY_LEN]>,
    pub confirm_server: Zeroizing<[u8; KEY_LEN]>,
    transcript_hash: [u8; 32],
}

impl SessionKeys {
    /// HKDF-SHA256 with the transcript hash as salt and one distinct info
    /// label per derived key.
    pub fn derive(shared: &[u8], transcript_hash: [u8; 32]) -> Self {
        let hkdf = Hkdf::<Sha256>::new(Some(&transcript_hash), shared);
        let expand = |info: &[u8]| {
            let mut key = Zeroizing::new([0_u8; KEY_LEN]);
            // 32 bytes is far below HKDF-SHA256's 8160-byte output limit.
            hkdf.expand(info, key.as_mut())
                .expect("HKDF output length is valid");
            key
        };
        Self {
            c2s: expand(INFO_C2S),
            s2c: expand(INFO_S2C),
            confirm_client: expand(INFO_CONFIRM_CLIENT),
            confirm_server: expand(INFO_CONFIRM_SERVER),
            transcript_hash,
        }
    }

    /// Keys of the host's own session: derived from the owner key the
    /// server hands its embedder, bound to that session's id. No handshake.
    pub fn owner(owner_key: &[u8; KEY_LEN], session_id: &str) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(OWNER_TRANSCRIPT_LABEL);
        hasher.update((session_id.len() as u32).to_be_bytes());
        hasher.update(session_id.as_bytes());
        Self::derive(owner_key, hasher.finalize().into())
    }

    /// What the server sends to prove it derived the same keys.
    pub fn server_confirmation(&self) -> [u8; 32] {
        confirmation(&self.confirm_server, &self.transcript_hash)
    }

    /// What the client sends back to prove the same.
    pub fn client_confirmation(&self) -> [u8; 32] {
        confirmation(&self.confirm_client, &self.transcript_hash)
    }
}

fn confirmation(key: &[u8; KEY_LEN], transcript_hash: &[u8; 32]) -> [u8; 32] {
    // HMAC accepts keys of any length.
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(transcript_hash);
    mac.finalize().into_bytes().into()
}

/// Constant-time comparison of a received confirmation with the expected one.
pub fn confirmation_matches(expected: &[u8; 32], received: &[u8]) -> bool {
    received.len() == expected.len() && bool::from(expected.ct_eq(received))
}

/// The client half of SPAKE2. Consumed by [`Spake2Client::finish`].
pub struct Spake2Client {
    state: Spake2<Ed25519Group>,
    message: Vec<u8>,
}

impl Spake2Client {
    pub fn start(secret: &[u8], instance_id: &str) -> Self {
        let (state, message) = Spake2::<Ed25519Group>::start_a(
            &Password::new(secret),
            &Identity::new(CLIENT_IDENTITY.as_bytes()),
            &Identity::new(server_identity(instance_id).as_bytes()),
        );
        Self { state, message }
    }

    /// The message to send in `POST /v1/handshake`.
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// Derives the session keys from the server's message and checks the
    /// server's key confirmation before returning them. A wrong secret fails
    /// here, before the client proves anything to the server.
    pub fn finish(
        self,
        transcript: &Transcript<'_>,
        server_confirmation: &[u8],
    ) -> Result<SessionKeys, TransportError> {
        let shared = Zeroizing::new(
            self.state
                .finish(transcript.server_message)
                .map_err(|_| TransportError::BadMessage)?,
        );
        let keys = SessionKeys::derive(&shared, transcript.hash());
        if !confirmation_matches(&keys.server_confirmation(), server_confirmation) {
            return Err(TransportError::WrongSecret);
        }
        Ok(keys)
    }
}

/// The server half of SPAKE2 in one step: the server's message, and the
/// shared secret derived from the client's.
pub fn spake2_server(
    secret: &[u8],
    instance_id: &str,
    client_message: &[u8],
) -> Result<(Vec<u8>, Zeroizing<Vec<u8>>), TransportError> {
    let (state, message) = Spake2::<Ed25519Group>::start_b(
        &Password::new(secret),
        &Identity::new(CLIENT_IDENTITY.as_bytes()),
        &Identity::new(server_identity(instance_id).as_bytes()),
    );
    let shared = state
        .finish(client_message)
        .map_err(|_| TransportError::BadMessage)?;
    Ok((message, Zeroizing::new(shared)))
}

/// One direction's AES-256-GCM key, expanded once.
pub struct EnvelopeKey {
    key: LessSafeKey,
    prefix: [u8; 4],
}

impl EnvelopeKey {
    pub fn new(key: &[u8; KEY_LEN], prefix: [u8; 4]) -> Self {
        let unbound = UnboundKey::new(&AES_256_GCM, key).expect("AES-256 keys are 32 bytes");
        Self {
            key: LessSafeKey::new(unbound),
            prefix,
        }
    }

    fn nonce(&self, counter: u64) -> Nonce {
        let mut nonce = [0_u8; 12];
        nonce[..4].copy_from_slice(&self.prefix);
        nonce[4..].copy_from_slice(&counter.to_be_bytes());
        Nonce::assume_unique_for_key(nonce)
    }

    /// Encrypts `buffer[from..]` in place and appends the tag. Each counter
    /// must be sealed at most once under this key.
    pub fn seal_in_place(&self, counter: u64, aad: &[u8], buffer: &mut Vec<u8>, from: usize) {
        let tag = self
            .key
            .seal_in_place_separate_tag(self.nonce(counter), Aad::from(aad), &mut buffer[from..])
            // AES-GCM sealing only fails past ~64 GiB, far above any body.
            .expect("AES-GCM seal");
        buffer.extend_from_slice(tag.as_ref());
    }

    /// Decrypts `ciphertext || tag` in place and returns the plaintext part.
    pub fn open_in_place<'a>(
        &self,
        counter: u64,
        aad: &[u8],
        sealed: &'a mut [u8],
    ) -> Result<&'a mut [u8], TransportError> {
        if sealed.len() < TAG_LEN {
            return Err(TransportError::BadEnvelope);
        }
        self.key
            .open_in_place(self.nonce(counter), Aad::from(aad), sealed)
            .map_err(|_| TransportError::BadEnvelope)
    }

    /// Convenience for small payloads: a new `ciphertext || tag` vector.
    pub fn seal(&self, counter: u64, aad: &[u8], plaintext: &[u8]) -> Vec<u8> {
        let mut buffer = Vec::with_capacity(plaintext.len() + TAG_LEN);
        buffer.extend_from_slice(plaintext);
        self.seal_in_place(counter, aad, &mut buffer, 0);
        buffer
    }

    pub fn open(&self, counter: u64, aad: &[u8], sealed: &[u8]) -> Result<Vec<u8>, TransportError> {
        let mut buffer = sealed.to_vec();
        let len = self.open_in_place(counter, aad, &mut buffer)?.len();
        buffer.truncate(len);
        Ok(buffer)
    }
}

/// Sliding anti-replay window (RFC 4303 §3.4.3 style): accepts each counter
/// once, and any counter up to [`REPLAY_WINDOW`] − 1 behind the highest seen.
#[derive(Debug, Default)]
pub struct ReplayWindow {
    /// Highest counter accepted so far; meaningless until `seen` is set.
    top: u64,
    seen: bool,
    /// Bit `i` of the window marks counter `top - i` as used.
    bits: [u64; (REPLAY_WINDOW / 64) as usize],
}

impl ReplayWindow {
    /// Marks `counter` as used and reports whether it was new and recent
    /// enough. Call only after the envelope authenticated, so forged
    /// envelopes can never move the window.
    pub fn accept(&mut self, counter: u64) -> bool {
        if !self.seen {
            self.seen = true;
            self.top = counter;
            self.bits = Default::default();
            self.bits[0] = 1;
            return true;
        }
        if counter > self.top {
            self.shift(counter - self.top);
            self.top = counter;
            self.bits[0] |= 1;
            return true;
        }
        let behind = self.top - counter;
        if behind >= REPLAY_WINDOW {
            return false;
        }
        let (word, bit) = ((behind / 64) as usize, behind % 64);
        if self.bits[word] & (1 << bit) != 0 {
            return false;
        }
        self.bits[word] |= 1 << bit;
        true
    }

    /// Ages every mark by `by` positions; marks past the window fall off.
    fn shift(&mut self, by: u64) {
        if by >= REPLAY_WINDOW {
            self.bits = Default::default();
            return;
        }
        let words = (by / 64) as usize;
        let bits = (by % 64) as u32;
        let len = self.bits.len();
        for index in (0..len).rev() {
            let source = index.checked_sub(words);
            let high = source.map_or(0, |source| self.bits[source]);
            let low = source
                .and_then(|source| source.checked_sub(1))
                .map_or(0, |source| self.bits[source]);
            self.bits[index] = if bits == 0 {
                high
            } else {
                (high << bits) | (low >> (64 - bits))
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript<'a>(client: &'a [u8], server: &'a [u8]) -> Transcript<'a> {
        Transcript {
            mode: "password",
            device_id: "",
            zstd: true,
            instance_id: "instance",
            session_id: "session",
            client_message: client,
            server_message: server,
        }
    }

    fn handshake(
        client_secret: &[u8],
        server_secret: &[u8],
    ) -> Result<(SessionKeys, SessionKeys), TransportError> {
        let client = Spake2Client::start(client_secret, "instance");
        let client_message = client.message().to_vec();
        let (server_message, shared) = spake2_server(server_secret, "instance", &client_message)?;
        let server_keys =
            SessionKeys::derive(&shared, transcript(&client_message, &server_message).hash());
        let client_keys = client.finish(
            &transcript(&client_message, &server_message),
            &server_keys.server_confirmation(),
        )?;
        Ok((client_keys, server_keys))
    }

    #[test]
    fn spake2_roundtrip_derives_matching_keys_and_confirmations() {
        let (client, server) = handshake(b"hunter2", b"hunter2").unwrap();
        assert_eq!(*client.c2s, *server.c2s);
        assert_eq!(*client.s2c, *server.s2c);
        assert_ne!(*client.c2s, *client.s2c, "each direction has its own key");
        assert_ne!(*client.confirm_client, *client.confirm_server);
        assert!(confirmation_matches(
            &server.client_confirmation(),
            &client.client_confirmation()
        ));
        // The two confirmations differ, so neither side can reflect the other's.
        assert_ne!(client.client_confirmation(), client.server_confirmation());
    }

    #[test]
    fn a_wrong_secret_fails_at_key_confirmation() {
        assert_eq!(
            handshake(b"hunter2", b"hunter3").err(),
            Some(TransportError::WrongSecret)
        );
        assert_eq!(
            handshake(b"", b"123456").err(),
            Some(TransportError::WrongSecret)
        );
    }

    #[test]
    fn a_changed_transcript_field_fails_confirmation() {
        let client = Spake2Client::start(b"pw", "instance");
        let client_message = client.message().to_vec();
        let (server_message, shared) = spake2_server(b"pw", "instance", &client_message).unwrap();
        let server_keys =
            SessionKeys::derive(&shared, transcript(&client_message, &server_message).hash());
        // The client believes zstd was not negotiated: a tampered request.
        let tampered = Transcript {
            zstd: false,
            ..transcript(&client_message, &server_message)
        };
        assert_eq!(
            client
                .finish(&tampered, &server_keys.server_confirmation())
                .err(),
            Some(TransportError::WrongSecret)
        );
    }

    #[test]
    fn malformed_spake2_messages_are_rejected() {
        assert_eq!(
            spake2_server(b"pw", "instance", b"short").err(),
            Some(TransportError::BadMessage)
        );
        // A server-side ('B') message where the client's ('A') belongs.
        let (server_message, _) = spake2_server(
            b"pw",
            "instance",
            Spake2Client::start(b"pw", "instance").message(),
        )
        .unwrap();
        assert_eq!(
            spake2_server(b"pw", "instance", &server_message).err(),
            Some(TransportError::BadMessage)
        );
    }

    #[test]
    fn envelopes_roundtrip_and_reject_tampering() {
        let key = [7_u8; KEY_LEN];
        let c2s = EnvelopeKey::new(&key, C2S_NONCE_PREFIX);
        let sealed = c2s.seal(5, b"session", b"hello");
        assert_eq!(c2s.open(5, b"session", &sealed).unwrap(), b"hello");

        let mut flipped = sealed.clone();
        flipped[0] ^= 1;
        assert!(
            c2s.open(5, b"session", &flipped).is_err(),
            "tampered ciphertext"
        );
        let mut bad_tag = sealed.clone();
        *bad_tag.last_mut().unwrap() ^= 1;
        assert!(c2s.open(5, b"session", &bad_tag).is_err(), "tampered tag");
        assert!(c2s.open(5, b"other", &sealed).is_err(), "wrong AAD");
        assert!(c2s.open(6, b"session", &sealed).is_err(), "wrong counter");
        assert!(c2s.open(5, b"session", &sealed[..10]).is_err(), "truncated");
        // Same key bytes, other direction: the nonce prefix differs.
        let s2c = EnvelopeKey::new(&key, S2C_NONCE_PREFIX);
        assert!(s2c.open(5, b"session", &sealed).is_err(), "wrong direction");
    }

    #[test]
    fn replay_window_accepts_each_recent_counter_once() {
        let mut window = ReplayWindow::default();
        assert!(window.accept(10));
        assert!(!window.accept(10), "replay");
        // Out of order within the window is fine, once each.
        for counter in [12, 11, 9, 14, 13] {
            assert!(window.accept(counter), "{counter}");
        }
        for counter in [9, 11, 12, 13, 14] {
            assert!(!window.accept(counter), "replay of {counter}");
        }
        assert!(window.accept(10 + REPLAY_WINDOW));
        assert!(!window.accept(10), "a full window behind the top");
        assert!(!window.accept(11), "inside the window and already used");
        assert!(window.accept(15), "inside the window, never used");
        // A jump larger than the window clears everything behind it.
        assert!(window.accept(u64::MAX - 1));
        assert!(window.accept(u64::MAX));
        assert!(!window.accept(u64::MAX - 1));
        assert!(window.accept(u64::MAX - REPLAY_WINDOW + 1));
        assert!(!window.accept(u64::MAX - REPLAY_WINDOW));
    }

    #[test]
    fn replay_window_shifts_marks_across_words() {
        let mut window = ReplayWindow::default();
        for counter in 1..=200 {
            assert!(window.accept(counter));
        }
        // Shift by a non-multiple of 64, then every old mark must still hold.
        assert!(window.accept(270));
        for counter in 1..=200 {
            assert!(!window.accept(counter), "{counter} was used");
        }
        for counter in 201..270 {
            assert!(window.accept(counter), "{counter} was not used");
        }
    }

    #[test]
    fn owner_keys_depend_on_the_session_id() {
        let key = [3_u8; KEY_LEN];
        let first = SessionKeys::owner(&key, "a");
        let again = SessionKeys::owner(&key, "a");
        let other = SessionKeys::owner(&key, "b");
        assert_eq!(*first.c2s, *again.c2s);
        assert_ne!(*first.c2s, *other.c2s);
        assert_ne!(*first.c2s, *first.s2c);
    }
}
