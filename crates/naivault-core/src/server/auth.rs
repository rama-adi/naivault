//! Protocol v4 login, per mounted vault: SPAKE2 handshakes, encrypted sessions, per-client
//! backoff, and rotating pairing codes. Every table here is bounded, so a
//! flood of handshakes cannot grow memory without limit.
//!
//! A handshake is charged as a failed attempt the moment it starts and only
//! refunded by a valid key confirmation. That makes "no confirm within 10 s"
//! a failure without a timer, and stops a client from opening many
//! handshakes in parallel before any of them counts.

use super::{Caller, ServerEvent, ServerState, emit, error_response_body, with_reader, with_store};
use crate::transport::{
    C2S_NONCE_PREFIX, COUNTER_LEN, EnvelopeKey, HANDSHAKE_COUNTER, KEY_LEN, ReplayWindow,
    S2C_NONCE_PREFIX, SessionKeys, Transcript, TransportError, confirmation_matches, spake2_server,
};
use base64::Engine;
use naivault_vault::DEVICE_KEY_LEN;
use naivault_vault::StoreError;
use rand::{Rng, RngCore};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, RwLock};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

/// A started handshake must be confirmed within this long.
pub(crate) const PENDING_TTL: Duration = Duration::from_secs(10);
/// Sessions unused for this long are dropped; the client re-handshakes.
pub(crate) const SESSION_IDLE_TTL: Duration = Duration::from_secs(30 * 60);
const MAX_PENDING: usize = 256;
const MAX_SESSIONS: usize = 512;
const MAX_TRACKED_CLIENTS: usize = 1024;
/// Failed handshakes a client gets before backoff starts.
const FREE_FAILURES: u32 = 5;
const MAX_BACKOFF: Duration = Duration::from_secs(60);
pub(crate) const PAIRING_CODE_TTL: Duration = Duration::from_secs(60);
/// Wrong attempts one pairing code survives before it is replaced.
pub(crate) const PAIRING_CODE_ATTEMPTS: u32 = 5;
const MAX_DEVICE_NAME_CHARS: usize = 64;

/// How clients log in, as `/v1/info` advertises it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthMode {
    /// Password-protected vault: the vault password is the SPAKE2 secret.
    Password,
    /// Open vault that requires a pairing code for new devices; paired
    /// devices log in with their device key.
    Pairing,
    /// Open vault: SPAKE2 with an empty secret. Encrypts against passive
    /// sniffing only; anyone who can reach the server can log in.
    Open,
}

impl AuthMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Pairing => "pairing",
            Self::Open => "open",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandshakeMode {
    Password,
    Pairing,
    Device,
    Open,
}

impl HandshakeMode {
    fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "password" => Self::Password,
            "pairing" => Self::Pairing,
            "device" => Self::Device,
            "open" => Self::Open,
            _ => return None,
        })
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Password => "password",
            Self::Pairing => "pairing",
            Self::Device => "device",
            Self::Open => "open",
        }
    }

    fn allowed_in(self, mode: AuthMode) -> bool {
        matches!(
            (mode, self),
            (AuthMode::Password, Self::Password)
                | (AuthMode::Pairing, Self::Pairing | Self::Device)
                | (AuthMode::Open, Self::Open)
        )
    }
}

/// One established session: its two envelope keys and replay window.
pub(crate) struct Session {
    pub(crate) id: String,
    c2s: EnvelopeKey,
    s2c: EnvelopeKey,
    pub(crate) caller: Caller,
    pub(crate) zstd: bool,
    device_id: Option<String>,
    replay: Mutex<ReplayWindow>,
    /// Milliseconds since [`Auth::epoch`] of the last accepted envelope.
    last_used_ms: AtomicU64,
}

impl Session {
    fn new(
        id: String,
        keys: &SessionKeys,
        caller: Caller,
        zstd: bool,
        device_id: Option<String>,
        now_ms: u64,
    ) -> Self {
        Self {
            id,
            c2s: EnvelopeKey::new(&keys.c2s, C2S_NONCE_PREFIX),
            s2c: EnvelopeKey::new(&keys.s2c, S2C_NONCE_PREFIX),
            caller,
            zstd,
            device_id,
            replay: Mutex::new(ReplayWindow::default()),
            last_used_ms: AtomicU64::new(now_ms),
        }
    }

    /// Authenticates and decrypts `counter || ciphertext || tag` in place,
    /// then spends the counter. Returns the counter and the plaintext range.
    pub(crate) fn open_request(
        &self,
        body: &mut [u8],
    ) -> Result<(u64, std::ops::Range<usize>), TransportError> {
        let raw_counter: [u8; COUNTER_LEN] = body
            .get(..COUNTER_LEN)
            .and_then(|raw| raw.try_into().ok())
            .ok_or(TransportError::BadEnvelope)?;
        let counter = u64::from_be_bytes(raw_counter);
        if counter == HANDSHAKE_COUNTER {
            return Err(TransportError::BadEnvelope);
        }
        let plain_len = self
            .c2s
            .open_in_place(counter, self.id.as_bytes(), &mut body[COUNTER_LEN..])?
            .len();
        // Only an authentic envelope may move the window.
        if !lock(&self.replay).accept(counter) {
            return Err(TransportError::BadEnvelope);
        }
        Ok((counter, COUNTER_LEN..COUNTER_LEN + plain_len))
    }

    /// Seals `wire[from..]` in place as the response to `counter`.
    pub(crate) fn seal_response(&self, counter: u64, wire: &mut Vec<u8>, from: usize) {
        self.s2c
            .seal_in_place(counter, self.id.as_bytes(), wire, from);
    }
}

struct Pending {
    keys: SessionKeys,
    ip: IpAddr,
    created: Instant,
    mode: HandshakeMode,
    device_id: Option<String>,
    zstd: bool,
}

/// Failed-handshake counters per key (a client IP, or the one global
/// pairing key), with exponential backoff once a key has failed
/// [`FREE_FAILURES`] times. The table holds at most `capacity` keys and
/// forgets the least recently touched one first.
pub(crate) struct RateLimiter<K> {
    entries: Mutex<HashMap<K, Strikes>>,
    capacity: usize,
}

#[derive(Clone, Copy)]
struct Strikes {
    failures: u32,
    last_failure: Instant,
}

impl<K: Copy + Eq + Hash> RateLimiter<K> {
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            capacity,
        }
    }

    /// How long `key` must wait before its next attempt, if at all.
    pub(crate) fn retry_after(&self, key: K, now: Instant) -> Option<Duration> {
        let entries = lock(&self.entries);
        let strikes = entries.get(&key)?;
        let until = strikes.last_failure + backoff(strikes.failures);
        (until > now).then(|| until - now)
    }

    pub(crate) fn fail(&self, key: K, now: Instant) {
        let mut entries = lock(&self.entries);
        if !entries.contains_key(&key) && entries.len() >= self.capacity {
            let oldest = entries
                .iter()
                .min_by_key(|(_, strikes)| strikes.last_failure)
                .map(|(key, _)| *key);
            if let Some(oldest) = oldest {
                entries.remove(&oldest);
            }
        }
        let strikes = entries.entry(key).or_insert(Strikes {
            failures: 0,
            last_failure: now,
        });
        strikes.failures = strikes.failures.saturating_add(1);
        strikes.last_failure = now;
    }

    /// One successful login clears the key's record.
    pub(crate) fn succeed(&self, key: K) {
        lock(&self.entries).remove(&key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.entries).len()
    }
}

/// No wait for the first [`FREE_FAILURES`] failures, then 1 s, 2 s, 4 s …
/// capped at [`MAX_BACKOFF`].
fn backoff(failures: u32) -> Duration {
    if failures < FREE_FAILURES {
        return Duration::ZERO;
    }
    let exponent = (failures - FREE_FAILURES).min(16);
    Duration::from_secs(1_u64 << exponent).min(MAX_BACKOFF)
}

/// The current pairing code and when it was issued. A code is replaced
/// after [`PAIRING_CODE_TTL`], after [`PAIRING_CODE_ATTEMPTS`] attempts that
/// were not confirmed, and right after it pairs a device (single use).
struct Pairing {
    required: bool,
    code: Zeroizing<String>,
    issued: Instant,
    attempts: u32,
}

impl Pairing {
    fn new(required: bool, now: Instant) -> Self {
        Self {
            required,
            code: new_pairing_code(),
            issued: now,
            attempts: 0,
        }
    }

    fn rotate(&mut self, now: Instant) {
        self.code = new_pairing_code();
        self.issued = now;
        self.attempts = 0;
    }

    fn refresh(&mut self, now: Instant) {
        if now.duration_since(self.issued) >= PAIRING_CODE_TTL
            || self.attempts >= PAIRING_CODE_ATTEMPTS
        {
            self.rotate(now);
        }
    }

    /// The code one new handshake is checked against; counts the attempt.
    fn code_for_attempt(&mut self, now: Instant) -> Zeroizing<String> {
        self.refresh(now);
        self.attempts += 1;
        self.code.clone()
    }
}

fn new_pairing_code() -> Zeroizing<String> {
    Zeroizing::new(format!("{:06}", rand::thread_rng().gen_range(0..1_000_000)))
}

/// What the host shows next to the "Require pairing code" switch.
#[derive(Debug, Clone)]
pub struct PairingStatus {
    pub required: bool,
    /// Pairing only applies to open vaults; password vaults use the password.
    pub available: bool,
    /// The current code, while pairing is required.
    pub code: Option<String>,
    pub expires_in: Option<Duration>,
}

pub(crate) struct Auth {
    pub(crate) instance_id: String,
    password: Option<Zeroizing<Vec<u8>>>,
    pairing: Mutex<Pairing>,
    pending: Mutex<HashMap<String, Pending>>,
    sessions: RwLock<HashMap<String, Arc<Session>>>,
    clients: RateLimiter<IpAddr>,
    /// Pairing attempts from every client together: a code has only a
    /// million values, so many clients must not multiply the guess rate.
    pairing_attempts: RateLimiter<()>,
    /// The owner session's id and key until the embedder takes them.
    owner_credentials: Mutex<Option<(String, Zeroizing<[u8; KEY_LEN]>)>>,
    epoch: Instant,
}

impl Auth {
    pub(crate) fn new(
        instance_id: String,
        password: Option<String>,
        pairing_required: bool,
    ) -> Self {
        let epoch = Instant::now();
        let mut owner_key = Zeroizing::new([0_u8; KEY_LEN]);
        rand::thread_rng().fill_bytes(owner_key.as_mut());
        let owner_id = random_id();
        let owner = Session::new(
            owner_id.clone(),
            &SessionKeys::owner(&owner_key, &owner_id),
            Caller::Owner,
            false,
            None,
            0,
        );
        Self {
            instance_id,
            password: password
                .filter(|value| !value.is_empty())
                .map(|value| Zeroizing::new(value.into_bytes())),
            pairing: Mutex::new(Pairing::new(pairing_required, epoch)),
            pending: Mutex::new(HashMap::new()),
            sessions: RwLock::new(HashMap::from([(owner_id.clone(), Arc::new(owner))])),
            clients: RateLimiter::new(MAX_TRACKED_CLIENTS),
            pairing_attempts: RateLimiter::new(1),
            owner_credentials: Mutex::new(Some((owner_id, owner_key))),
            epoch,
        }
    }

    pub(crate) fn password_protected(&self) -> bool {
        self.password.is_some()
    }

    pub(crate) fn mode(&self) -> AuthMode {
        if self.password.is_some() {
            AuthMode::Password
        } else if lock(&self.pairing).required {
            AuthMode::Pairing
        } else {
            AuthMode::Open
        }
    }

    /// Hands out the owner session once. A second holder would reuse the
    /// session's nonces, so later calls get `None`.
    pub(crate) fn take_owner_credentials(&self) -> Option<(String, Zeroizing<[u8; KEY_LEN]>)> {
        lock(&self.owner_credentials).take()
    }

    fn now_ms(&self, now: Instant) -> u64 {
        now.duration_since(self.epoch).as_millis() as u64
    }

    /// The live session `id`, if it exists and has not idled out.
    pub(crate) fn session(&self, id: &str, now: Instant) -> Option<Arc<Session>> {
        let session = read(&self.sessions).get(id).cloned()?;
        let now_ms = self.now_ms(now);
        let idle = now_ms.saturating_sub(session.last_used_ms.load(Ordering::Relaxed));
        if session.caller != Caller::Owner && idle >= SESSION_IDLE_TTL.as_millis() as u64 {
            write(&self.sessions).remove(id);
            return None;
        }
        session.last_used_ms.store(now_ms, Ordering::Relaxed);
        Some(session)
    }

    fn insert_session(&self, session: Session, now: Instant) {
        let now_ms = self.now_ms(now);
        let idle_ms = SESSION_IDLE_TTL.as_millis() as u64;
        let mut sessions = write(&self.sessions);
        if sessions.len() >= MAX_SESSIONS {
            sessions.retain(|_, session| {
                session.caller == Caller::Owner
                    || now_ms.saturating_sub(session.last_used_ms.load(Ordering::Relaxed)) < idle_ms
            });
        }
        if sessions.len() >= MAX_SESSIONS {
            // Still full of live sessions: drop the least recently used one.
            let oldest = sessions
                .values()
                .filter(|session| session.caller != Caller::Owner)
                .min_by_key(|session| session.last_used_ms.load(Ordering::Relaxed))
                .map(|session| session.id.clone());
            if let Some(oldest) = oldest {
                sessions.remove(&oldest);
            }
        }
        sessions.insert(session.id.clone(), Arc::new(session));
    }

    /// Ends every client session (the owner's stays) and every pending
    /// handshake, e.g. when the host starts requiring pairing codes; or,
    /// given a device, only that device's sessions and handshakes.
    pub(crate) fn revoke_clients(&self, device_id: Option<&str>) {
        let kept = |owner: Option<&str>| device_id.is_some_and(|device| owner != Some(device));
        write(&self.sessions).retain(|_, session| {
            session.caller == Caller::Owner || kept(session.device_id.as_deref())
        });
        lock(&self.pending).retain(|_, pending| kept(pending.device_id.as_deref()));
    }

    pub(crate) fn pairing_status(&self, now: Instant) -> PairingStatus {
        let available = self.password.is_none();
        let mut pairing = lock(&self.pairing);
        let active = available && pairing.required;
        if active {
            pairing.refresh(now);
        }
        PairingStatus {
            required: pairing.required,
            available,
            code: active.then(|| pairing.code.to_string()),
            expires_in: active
                .then(|| PAIRING_CODE_TTL.saturating_sub(now.duration_since(pairing.issued))),
        }
    }

    pub(crate) fn set_pairing_required(&self, required: bool, now: Instant) {
        let mut pairing = lock(&self.pairing);
        let tightened = required && !pairing.required;
        pairing.required = required;
        pairing.rotate(now);
        drop(pairing);
        // Devices that joined while the vault was open must now pair.
        if tightened {
            self.revoke_clients(None);
        }
    }

    pub(crate) fn revoke_device(&self, device_id: &str) {
        self.revoke_clients(Some(device_id));
    }
}

/// A plaintext reply of the login routes: status, CBOR body, and the
/// `retry-after` seconds of a 429.
pub(crate) type PlainResponse = (u16, Vec<u8>, Option<u64>);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeRequest {
    mode: String,
    device_id: Option<String>,
    #[serde(with = "serde_bytes")]
    msg: Vec<u8>,
    #[serde(default)]
    zstd: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HandshakeReply<'a> {
    session_id: &'a str,
    #[serde(with = "serde_bytes")]
    msg: &'a [u8],
    #[serde(with = "serde_bytes")]
    confirm: &'a [u8],
}

/// `POST /v1/handshake`: the server's SPAKE2 message and key confirmation.
pub(crate) fn handshake_route(state: &ServerState, body: &[u8], ip: IpAddr) -> PlainResponse {
    handshake_at(state, body, ip, Instant::now())
}

fn handshake_at(state: &ServerState, body: &[u8], ip: IpAddr, now: Instant) -> PlainResponse {
    let auth = &state.auth;
    if let Some(wait) = auth.clients.retry_after(ip, now) {
        return rate_limited(wait);
    }
    let Ok(request) = serde_cbor::from_slice::<HandshakeRequest>(body) else {
        return plain_error(400, "bad_request");
    };
    let Some(mode) = HandshakeMode::parse(&request.mode) else {
        return plain_error(400, "bad_request");
    };
    let auth_mode = auth.mode();
    if !mode.allowed_in(auth_mode) {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct WrongMode {
            error: &'static str,
            auth_mode: &'static str,
        }
        let body = serde_cbor::to_vec(&WrongMode {
            error: "auth_mode",
            auth_mode: auth_mode.as_str(),
        })
        .unwrap_or_default();
        return (409, body, None);
    }
    if mode == HandshakeMode::Pairing
        && let Some(wait) = auth.pairing_attempts.retry_after((), now)
    {
        return rate_limited(wait);
    }
    let device_id = match (mode, request.device_id) {
        (HandshakeMode::Device, Some(id)) if !id.is_empty() && id.len() <= 64 => Some(id),
        (HandshakeMode::Device, _) => return plain_error(400, "bad_request"),
        _ => None,
    };

    // Charged now, refunded by a valid confirmation (see the module docs).
    auth.clients.fail(ip, now);
    let secret: Zeroizing<Vec<u8>> = match mode {
        HandshakeMode::Password => match &auth.password {
            Some(password) => password.clone(),
            None => return plain_error(500, "server_error"),
        },
        HandshakeMode::Open => Zeroizing::new(Vec::new()),
        HandshakeMode::Pairing => {
            auth.pairing_attempts.fail((), now);
            Zeroizing::new(
                lock(&auth.pairing)
                    .code_for_attempt(now)
                    .as_bytes()
                    .to_vec(),
            )
        }
        HandshakeMode::Device => {
            let id = device_id.as_deref().unwrap_or_default();
            match with_reader(state, |reader| reader.paired_device_key(id)) {
                Ok(Some(key)) => Zeroizing::new(key.to_vec()),
                // An unknown device runs the handshake with a random key, so
                // it fails at confirmation exactly like a wrong key would and
                // the reply does not reveal which device ids exist.
                Ok(None) => {
                    let mut random = Zeroizing::new(vec![0_u8; DEVICE_KEY_LEN]);
                    rand::thread_rng().fill_bytes(&mut random);
                    random
                }
                Err(_) => return plain_error(500, "server_error"),
            }
        }
    };

    let Ok((server_message, shared)) = spake2_server(&secret, &auth.instance_id, &request.msg)
    else {
        return plain_error(400, "bad_request");
    };
    let session_id = random_id();
    let transcript = Transcript {
        mode: mode.as_str(),
        device_id: device_id.as_deref().unwrap_or_default(),
        zstd: request.zstd,
        instance_id: &auth.instance_id,
        session_id: &session_id,
        client_message: &request.msg,
        server_message: &server_message,
    };
    let keys = SessionKeys::derive(&shared, transcript.hash());
    let confirm = keys.server_confirmation();
    {
        let mut pending = lock(&auth.pending);
        pending.retain(|_, pending| now.duration_since(pending.created) < PENDING_TTL);
        if pending.len() >= MAX_PENDING {
            // Every slot is fresh: drop the oldest. It was charged already.
            let oldest = pending
                .iter()
                .min_by_key(|(_, pending)| pending.created)
                .map(|(id, _)| id.clone());
            if let Some(oldest) = oldest {
                pending.remove(&oldest);
            }
        }
        pending.insert(
            session_id.clone(),
            Pending {
                keys,
                ip,
                created: now,
                mode,
                device_id,
                zstd: request.zstd,
            },
        );
    }
    let body = serde_cbor::to_vec(&HandshakeReply {
        session_id: &session_id,
        msg: &server_message,
        confirm: &confirm,
    })
    .unwrap_or_default();
    (200, body, None)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfirmRequest {
    session_id: String,
    #[serde(with = "serde_bytes")]
    confirm: Vec<u8>,
    /// Pairing only: the device's name, sealed under c2s with the reserved
    /// handshake counter.
    #[serde(default, with = "serde_bytes")]
    name: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct ConfirmReply {
    ok: bool,
    /// Pairing only: `{deviceId, deviceKey}` sealed under s2c with the
    /// reserved handshake counter.
    #[serde(skip_serializing_if = "Option::is_none", with = "serde_bytes")]
    device: Option<Vec<u8>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct DeviceCredentials<'a> {
    device_id: &'a str,
    #[serde(with = "serde_bytes")]
    device_key: &'a [u8],
}

/// `POST /v1/handshake/confirm`: checks the client's key confirmation and,
/// only then, makes the session usable.
pub(crate) fn confirm_route(
    state: &ServerState,
    body: &[u8],
    ip: IpAddr,
    client: &str,
) -> PlainResponse {
    confirm_at(state, body, ip, client, Instant::now())
}

fn confirm_at(
    state: &ServerState,
    body: &[u8],
    ip: IpAddr,
    client: &str,
    now: Instant,
) -> PlainResponse {
    let auth = &state.auth;
    let Ok(request) = serde_cbor::from_slice::<ConfirmRequest>(body) else {
        return plain_error(400, "bad_request");
    };
    let pending = {
        let mut pending = lock(&auth.pending);
        // Another address cannot cancel a handshake it did not start.
        if pending
            .get(&request.session_id)
            .is_none_or(|entry| entry.ip != ip)
        {
            return plain_error(401, "handshake");
        }
        pending.remove(&request.session_id)
    };
    let Some(pending) = pending else {
        return plain_error(401, "handshake");
    };
    if now.duration_since(pending.created) >= PENDING_TTL
        || !confirmation_matches(&pending.keys.client_confirmation(), &request.confirm)
    {
        // The attempt stays charged.
        return plain_error(401, "handshake");
    }

    let session = Session::new(
        request.session_id,
        &pending.keys,
        Caller::Client,
        pending.zstd,
        pending.device_id.clone(),
        auth.now_ms(now),
    );
    let mut device = None;
    match pending.mode {
        HandshakeMode::Pairing => {
            let name = request
                .name
                .and_then(|sealed| {
                    EnvelopeKey::new(&pending.keys.c2s, C2S_NONCE_PREFIX)
                        .open(HANDSHAKE_COUNTER, session.id.as_bytes(), &sealed)
                        .ok()
                })
                .map(|bytes| device_name(&String::from_utf8_lossy(&bytes)))
                .unwrap_or_else(|| "Unnamed device".to_string());
            let device_id = random_id();
            let mut device_key = Zeroizing::new([0_u8; DEVICE_KEY_LEN]);
            rand::thread_rng().fill_bytes(device_key.as_mut());
            match with_store(state, |store| {
                store.add_paired_device(&device_id, &name, &device_key)
            }) {
                Ok(()) => {}
                Err(StoreError::InvalidMetadata(_)) => return plain_error(409, "device_limit"),
                Err(_) => return plain_error(500, "server_error"),
            }
            // Single use: the next device needs the next code.
            lock(&auth.pairing).rotate(now);
            auth.pairing_attempts.succeed(());
            let credentials = Zeroizing::new(
                serde_cbor::to_vec(&DeviceCredentials {
                    device_id: &device_id,
                    device_key: device_key.as_ref(),
                })
                .unwrap_or_default(),
            );
            device = Some(EnvelopeKey::new(&pending.keys.s2c, S2C_NONCE_PREFIX).seal(
                HANDSHAKE_COUNTER,
                session.id.as_bytes(),
                &credentials,
            ));
            let session = Session {
                device_id: Some(device_id),
                ..session
            };
            auth.insert_session(session, now);
        }
        HandshakeMode::Device => {
            if let Some(id) = &pending.device_id {
                // Best effort: a read-only vault still lets the device in.
                let _ = with_store(state, |store| store.touch_paired_device(id));
            }
            auth.insert_session(session, now);
        }
        HandshakeMode::Password | HandshakeMode::Open => auth.insert_session(session, now),
    }
    auth.clients.succeed(ip);
    emit(
        state,
        ServerEvent::Authenticated {
            client: client.to_string(),
            vault: state.label(),
        },
    );
    let body = serde_cbor::to_vec(&ConfirmReply { ok: true, device }).unwrap_or_default();
    (200, body, None)
}

/// Printable, single-line, at most [`MAX_DEVICE_NAME_CHARS`] characters.
fn device_name(raw: &str) -> String {
    let name: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .take(MAX_DEVICE_NAME_CHARS)
        .collect();
    let name = name.trim();
    if name.is_empty() {
        "Unnamed device".to_string()
    } else {
        name.to_string()
    }
}

fn rate_limited(wait: Duration) -> PlainResponse {
    // Whole seconds, rounded up, so clients never retry early.
    let seconds = wait.as_millis().div_ceil(1000).max(1) as u64;
    (429, error_response_body("rate_limited"), Some(seconds))
}

fn plain_error(status: u16, code: &str) -> PlainResponse {
    (status, error_response_body(code), None)
}

/// 16 random bytes as URL-safe base64: session and device ids.
pub(crate) fn random_id() -> String {
    let mut bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn read<T>(lock: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_starts_after_five_failures_and_caps_at_a_minute() {
        let limiter = RateLimiter::<u8>::new(4);
        let start = Instant::now();
        for _ in 0..4 {
            limiter.fail(1, start);
            assert_eq!(limiter.retry_after(1, start), None);
        }
        limiter.fail(1, start);
        assert_eq!(limiter.retry_after(1, start), Some(Duration::from_secs(1)));
        assert_eq!(limiter.retry_after(1, start + Duration::from_secs(1)), None);
        limiter.fail(1, start);
        assert_eq!(limiter.retry_after(1, start), Some(Duration::from_secs(2)));
        limiter.fail(1, start);
        assert_eq!(limiter.retry_after(1, start), Some(Duration::from_secs(4)));
        for _ in 0..20 {
            limiter.fail(1, start);
        }
        assert_eq!(limiter.retry_after(1, start), Some(MAX_BACKOFF));
        // Another client is unaffected, and success resets.
        assert_eq!(limiter.retry_after(2, start), None);
        limiter.succeed(1);
        assert_eq!(limiter.retry_after(1, start), None);
    }

    #[test]
    fn rate_limiter_memory_is_bounded() {
        let limiter = RateLimiter::<u32>::new(8);
        let start = Instant::now();
        for key in 0..100 {
            limiter.fail(key, start + Duration::from_millis(u64::from(key)));
        }
        assert_eq!(limiter.len(), 8);
        // The most recent keys survive.
        for _ in 0..4 {
            limiter.fail(99, start + Duration::from_secs(1));
        }
        assert!(
            limiter
                .retry_after(99, start + Duration::from_secs(1))
                .is_some()
        );
    }

    #[test]
    fn pairing_codes_rotate_on_expiry_and_after_five_attempts() {
        let start = Instant::now();
        let mut pairing = Pairing::new(true, start);
        let first = pairing.code_for_attempt(start);
        assert_eq!(first.len(), 6);
        assert!(first.chars().all(|digit| digit.is_ascii_digit()));
        for _ in 1..PAIRING_CODE_ATTEMPTS {
            assert_eq!(pairing.code_for_attempt(start), first);
        }
        // The sixth attempt is checked against a fresh code. (A fresh code
        // equals the old one with probability 1e-6; compare issue times.)
        let issued = pairing.issued;
        let _ = pairing.code_for_attempt(start + Duration::from_millis(1));
        assert_ne!(pairing.issued, issued);
        assert_eq!(pairing.attempts, 1);

        let issued = pairing.issued;
        pairing.refresh(issued + PAIRING_CODE_TTL - Duration::from_millis(1));
        assert_eq!(pairing.issued, issued);
        pairing.refresh(issued + PAIRING_CODE_TTL);
        assert_ne!(pairing.issued, issued);
    }

    #[test]
    fn device_names_are_single_line_and_bounded() {
        assert_eq!(device_name("  Rama's\nMacBook\u{7} "), "Rama'sMacBook");
        assert_eq!(device_name("\n\t"), "Unnamed device");
        assert_eq!(
            device_name(&"x".repeat(500)).chars().count(),
            MAX_DEVICE_NAME_CHARS
        );
    }
}
