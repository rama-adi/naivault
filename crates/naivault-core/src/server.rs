//! Small, dependency-light HTTP server for unlocked vault stores.
//!
//! One [`Hub`] per process listens on one port and serves every vault mounted
//! on it ([`Hub::mount`]). Each mount keeps what belongs to its vault: the
//! login (password or pairing), sessions, access policy and change feed. A
//! client picks the vault by its mount id: `/v1/info` lists the mounts the
//! caller may see, the handshake names one, and every envelope carries it in
//! `x-vault`. Loopback callers see every mount; LAN callers only the ones
//! shared on the LAN, and the hub listens beyond loopback only while at least
//! one is.
//!
//! It deliberately owns no SQLite connection: every request borrows the same
//! `Vault` mutex as the embedder. This keeps the vault key and SQLite
//! lifecycle in one place and makes closing the store authoritative.

use crate::discovery::{announce, computer_name};
use crate::transport::{KEY_LEN, TAG_LEN};
use crossbeam_channel as channel;
use naivault_vault::ImageInput;
use naivault_vault::PreparedImage;
use naivault_vault::StoreError;
use naivault_vault::{
    CaptionFilter, CategoryRecord, CompactThumbnailPage, PairedDeviceRecord,
    ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter, ThumbnailSummarySort, Vault, VaultReader,
};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::ops::{Deref, Range};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, RwLock, RwLockReadGuard, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

mod auth;

use auth::Auth;
pub use auth::{AuthMode, PairingStatus};

#[derive(Debug, Clone, Default)]
pub struct HubConfig {
    /// The port to listen on. `None` (or `Some(0)`) asks the OS for one, and
    /// so does a preferred port another program holds: a remembered port
    /// never keeps the hub from starting.
    pub port: Option<u16>,
    /// When set, auths and served requests are reported here for dashboards.
    pub events: Option<ServerEventSender>,
}

/// One vault on a hub.
#[derive(Debug, Clone, Default)]
pub struct MountConfig {
    /// The vault password of a password-protected vault: the SPAKE2 secret
    /// clients log in with. It never crosses the wire.
    pub password: Option<String>,
    /// Whether open vaults require a pairing code for new devices. `None`
    /// keeps the setting stored in the vault; `Some` replaces it (and stores
    /// it, when the vault is writable).
    pub pairing_required: Option<bool>,
    /// Default access for items without a specific rule: `none`, `read`, or
    /// `write`. Defaults to read.
    pub default_access: Option<String>,
    pub item_rules: Vec<ServerAccessRule>,
    /// Reachable from the LAN, not only from loopback. The hub listens on
    /// the LAN and announces itself while any mount is.
    pub lan_enabled: bool,
    /// Vault file name (e.g. `archive.naivl`) reported by `/v1/info` so
    /// clients can label the vault. Purely cosmetic metadata.
    pub vault_file_name: Option<String>,
}

/// Host-side handle for observing live server activity. The TUI clones this;
/// the server side only ever does non-blocking sends.
#[derive(Clone)]
pub struct ServerEventSender {
    sender: channel::Sender<ServerEvent>,
}

impl std::fmt::Debug for ServerEventSender {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("ServerEventSender")
    }
}

impl ServerEventSender {
    pub fn new() -> (Self, ServerEventReceiver) {
        // A small bound keeps memory flat if a consumer stalls; overflowed
        // events are dropped rather than slowing down request handling.
        let (sender, receiver) = channel::bounded(256);
        (Self { sender }, ServerEventReceiver::new(receiver))
    }

    pub(crate) fn send(&self, event: ServerEvent) {
        let _ = self.sender.try_send(event);
    }
}

/// Receives live server events (auths and served requests). If the consumer
/// stalls, the sender drops events rather than blocking request handling.
pub struct ServerEventReceiver {
    receiver: channel::Receiver<ServerEvent>,
}

impl ServerEventReceiver {
    pub(crate) fn new(receiver: channel::Receiver<ServerEvent>) -> Self {
        Self { receiver }
    }

    /// Next event, or `None` once every sender is gone (server shut down).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<ServerEvent> {
        self.receiver.recv_timeout(timeout).ok()
    }
}

fn emit(state: &ServerState, event: ServerEvent) {
    emit_to(&state.events, event);
}

fn emit_to(events: &Option<ServerEventSender>, event: ServerEvent) {
    if let Some(events) = events {
        events.send(event);
    }
}

/// Monotonic mutation counter shared by every long-poll watcher on
/// `/v1/changes`. Reads never move the cursor; only successful mutations do,
/// so clients can treat any cursor advance as "refetch your caches".
///
/// A condvar beats a channel fan-out here: watchers park on one shared
/// generation instead of each owning a queue that would need pruning when
/// clients vanish mid-request.
#[derive(Default)]
struct ChangeFeed {
    cursor: Mutex<u64>,
    signal: Condvar,
    /// The vault was unmounted: nothing waits any more.
    closed: AtomicBool,
}

impl ChangeFeed {
    fn current(&self) -> u64 {
        *self
            .cursor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Bumps the cursor and wakes every parked watcher.
    fn publish(&self) -> u64 {
        let mut cursor = self
            .cursor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cursor += 1;
        self.signal.notify_all();
        *cursor
    }

    /// Wakes every watcher for good.
    fn close(&self) {
        let _cursor = self
            .cursor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.closed.store(true, Ordering::Release);
        self.signal.notify_all();
    }

    /// Waits until the cursor moves past `since` or the timeout elapses, and
    /// returns the cursor either way; an unchanged cursor tells the client
    /// to simply poll again.
    fn wait_after(&self, since: u64, timeout: Duration) -> u64 {
        let cursor = self
            .cursor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (cursor, _) = self
            .signal
            .wait_timeout_while(cursor, timeout, |cursor| {
                *cursor <= since && !self.closed.load(Ordering::Acquire)
            })
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *cursor
    }
}

#[derive(Debug, Clone)]
pub struct ServerAccessRule {
    pub image_id: String,
    pub access: String,
}

/// One mount as its host sees it.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub running: bool,
    /// The id clients address this vault by on the hub, new for every mount.
    pub mount_id: Option<String>,
    pub port: Option<u16>,
    pub local_address: Option<String>,
    pub network_addresses: Vec<String>,
    pub lan_enabled: bool,
    /// Whether clients log in with the vault password.
    pub auth_required: bool,
    /// How clients log in right now; pairing can be switched while running.
    pub auth_mode: AuthMode,
    /// The exact mDNS instance name LAN devices see when scanning, set only
    /// while this vault is shared on the LAN.
    pub discoverable_as: Option<String>,
}

/// Wire protocol version shared with the discovery announcement.
pub const PROTOCOL_VERSION: u8 = 5;

const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;
/// Maximum idle concurrent `VaultReader` handles retained per mounted vault.
const MAX_POOLED_READERS: usize = 16;
/// Per-connection scratch buffers that exceed this after a large image are
/// trimmed back down so long-lived keep-alive sockets do not retain peak RSS.
const MAX_RETAINED_SCRATCH_BYTES: usize = 4 * 1024 * 1024;
const TRIMMED_SCRATCH_BYTES: usize = 256 * 1024;
/// How long a kept-alive connection may sit between requests (and how long
/// any single read inside a request may stall) before the thread gives up.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// CBOR bodies below this size are sent as-is; zstd framing would eat most
/// of the saving and the round trip dominates anyway.
const ZSTD_MIN_BYTES: usize = 1024;
const CBOR: &str = "application/cbor";
/// Content type of every `/v1/x` envelope, request and response alike.
const ENVELOPE: &str = "application/octet-stream";

/// Protocol v5 binary envelope request method code (byte 0 of decrypted request).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum EnvelopeMethod {
    Get = 0,
    Post = 1,
    Delete = 2,
}

impl EnvelopeMethod {
    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Get),
            1 => Some(Self::Post),
            2 => Some(Self::Delete),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Post => "POST",
            Self::Delete => "DELETE",
        }
    }
}

/// Protocol v5 binary envelope content-type code (byte 3 of decrypted reply).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum ContentType {
    Cbor = 0,
    Png = 1,
    Jpeg = 2,
    Webp = 3,
    OctetStream = 4,
}

impl ContentType {
    fn from_mime(mime: &str) -> Self {
        match mime {
            "image/png" => Self::Png,
            "image/jpeg" => Self::Jpeg,
            "image/webp" => Self::Webp,
            "application/cbor" => Self::Cbor,
            _ => Self::OctetStream,
        }
    }

    fn sniff_image(bytes: &[u8]) -> Self {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Self::Png
        } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Self::Jpeg
        } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
            Self::Webp
        } else {
            Self::OctetStream
        }
    }

    #[cfg(test)]
    fn from_code(code: u8) -> Option<Self> {
        match code {
            0 => Some(Self::Cbor),
            1 => Some(Self::Png),
            2 => Some(Self::Jpeg),
            3 => Some(Self::Webp),
            4 => Some(Self::OctetStream),
            _ => None,
        }
    }

    #[cfg(test)]
    fn as_str(self) -> &'static str {
        match self {
            Self::Cbor => CBOR,
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::OctetStream => "application/octet-stream",
        }
    }
}

/// Bounded pool of concurrent `VaultReader` handles for one mounted vault.
///
/// Readers run SQLite WAL queries and encrypted arena `pread`s in parallel
/// across request threads without taking the vault writer mutex. Unmounting
/// calls [`ReaderPool::close_and_drain`] so every `nvlhd::Reader` is dropped
/// before the embedder closes the vault.
#[derive(Default)]
struct ReaderPool {
    state: Mutex<ReaderPoolState>,
    drained: Condvar,
}

#[derive(Default)]
struct ReaderPoolState {
    idle: Vec<VaultReader>,
    in_flight: usize,
    closed: bool,
}

struct PooledReader<'a> {
    pool: &'a ReaderPool,
    reader: Option<VaultReader>,
}

impl Deref for PooledReader<'_> {
    type Target = VaultReader;

    fn deref(&self) -> &VaultReader {
        self.reader.as_ref().expect("reader live until drop")
    }
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        let mut state = lock(&self.pool.state);
        state.in_flight -= 1;
        if let Some(reader) = self.reader.take()
            && !state.closed
            && state.idle.len() < MAX_POOLED_READERS
        {
            state.idle.push(reader);
        }
        if state.closed && state.in_flight == 0 {
            self.pool.drained.notify_all();
        }
    }
}

impl ReaderPool {
    fn acquire<'a>(
        &'a self,
        store: &Mutex<Option<Vault>>,
    ) -> std::result::Result<PooledReader<'a>, StoreError> {
        let existing = {
            let mut state = lock(&self.state);
            if state.closed {
                return Err(StoreError::Internal("vault closed"));
            }
            state.in_flight += 1;
            state.idle.pop()
        };
        if let Some(reader) = existing {
            return Ok(PooledReader {
                pool: self,
                reader: Some(reader),
            });
        }
        let created = {
            let guard = store
                .lock()
                .map_err(|_| StoreError::Internal("vault mutex poisoned"))?;
            match guard.as_ref() {
                Some(vault) => vault.reader(),
                None => Err(StoreError::Internal("vault closed")),
            }
        };
        match created {
            Ok(reader) => Ok(PooledReader {
                pool: self,
                reader: Some(reader),
            }),
            Err(error) => {
                let mut state = lock(&self.state);
                state.in_flight -= 1;
                if state.closed && state.in_flight == 0 {
                    self.drained.notify_all();
                }
                Err(error)
            }
        }
    }

    fn close_and_drain(&self) {
        let mut state = lock(&self.state);
        state.closed = true;
        state.idle.clear();
        while state.in_flight > 0 {
            state = self
                .drained
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }
}

type Response = (u16, ContentType);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemotePermission {
    None,
    Read,
    Write,
}

/// The access path is intentionally centralized here: the default applies to
/// every item without a specific rule, and `Write` on the reserved vault
/// pseudo-item gates the mutation routes.
#[derive(Debug, Clone)]
pub(crate) struct AccessPolicy {
    pub default_permission: RemotePermission,
    item_permissions: HashMap<String, RemotePermission>,
}

impl Default for AccessPolicy {
    fn default() -> Self {
        Self {
            default_permission: RemotePermission::Read,
            item_permissions: HashMap::new(),
        }
    }
}

impl AccessPolicy {
    fn from_parts(
        default_access: &str,
        item_rules: &[ServerAccessRule],
    ) -> std::result::Result<Self, StoreError> {
        let default_permission = parse_permission(default_access)?;
        let mut item_permissions = HashMap::with_capacity(item_rules.len());
        for rule in item_rules {
            if rule.image_id.is_empty() {
                return Err(StoreError::InvalidMetadata(
                    "empty server access rule image id",
                ));
            }
            item_permissions.insert(rule.image_id.clone(), parse_permission(&rule.access)?);
        }
        Ok(Self {
            default_permission,
            item_permissions,
        })
    }

    fn from_config(config: &MountConfig) -> std::result::Result<Self, StoreError> {
        Self::from_parts(
            config.default_access.as_deref().unwrap_or("read"),
            &config.item_rules,
        )
    }

    pub(crate) fn can_write_vault(&self) -> bool {
        self.permits_item("__vault_write__", RemotePermission::Write)
    }

    pub(crate) fn permits_item(&self, item_id: &str, requested: RemotePermission) -> bool {
        let granted = self
            .item_permissions
            .get(item_id)
            .copied()
            .unwrap_or(self.default_permission);
        matches!(granted, RemotePermission::Write)
            || matches!(
                (granted, requested),
                (RemotePermission::Read, RemotePermission::Read)
            )
    }

    fn is_unrestricted(&self) -> bool {
        // `write` grants read access to every item too, so it must not
        // trigger conservative suppression for otherwise unrestricted clients.
        matches!(
            self.default_permission,
            RemotePermission::Read | RemotePermission::Write
        ) && self.item_permissions.is_empty()
    }
}

/// The owner's fixed policy: write (and with it read) on every item.
static OWNER_POLICY: LazyLock<AccessPolicy> = LazyLock::new(|| AccessPolicy {
    default_permission: RemotePermission::Write,
    item_permissions: HashMap::new(),
});

/// Who a request speaks for: the owner of the session its envelope opened under.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Caller {
    /// Logged in with a handshake and bound by the host's access policy.
    Client,
    /// The embedding host app, holding the owner session: it acts on its own
    /// vault with full read and write rights, whatever the LAN policy says.
    Owner,
}

/// The policy one request is checked against. The owner's never changes; a
/// client's is a short read lock on the live, host-editable policy.
enum PolicyRef<'a> {
    Owner,
    Client(RwLockReadGuard<'a, AccessPolicy>),
}

impl Deref for PolicyRef<'_> {
    type Target = AccessPolicy;

    fn deref(&self) -> &AccessPolicy {
        match self {
            Self::Owner => &OWNER_POLICY,
            Self::Client(policy) => policy,
        }
    }
}

fn parse_permission(value: &str) -> std::result::Result<RemotePermission, StoreError> {
    match value {
        "none" => Ok(RemotePermission::None),
        "read" => Ok(RemotePermission::Read),
        "write" => Ok(RemotePermission::Write),
        _ => Err(StoreError::InvalidMetadata("invalid server access rule")),
    }
}

/// The server: one listener on one port for every mounted vault. Cheap to
/// clone; it stops (listener, discovery, open connections) once the last
/// clone and the last [`VaultMount`] are gone.
#[derive(Clone)]
pub struct Hub(Arc<HubInner>);

/// A [`Hub`] that does not keep it running, for an embedder that shares one
/// hub between every vault it opens and wants it gone when they are.
#[derive(Clone, Default)]
pub struct WeakHub(Weak<HubInner>);

impl WeakHub {
    pub fn upgrade(&self) -> Option<Hub> {
        self.0.upgrade().map(Hub)
    }
}

struct HubInner {
    /// What request threads need; they hold it, never the hub itself, so
    /// dropping the last handle really stops the hub.
    shared: Arc<Shared>,
    port: u16,
    control: Mutex<Control>,
}

/// The routing state every request thread reads.
struct Shared {
    /// Identifies this hub run in `/v1/info` and the discovery announcement.
    instance_id: String,
    computer_name: String,
    /// By mount id.
    mounts: RwLock<HashMap<String, Arc<ServerState>>>,
    connections: Arc<Connections>,
    events: Option<ServerEventSender>,
}

impl Shared {
    /// The mount `id`, if `ip` may reach it: loopback reaches every mount,
    /// the LAN only shared ones. A vault that is not shared answers a LAN
    /// peer exactly like one that does not exist.
    fn mount_for(&self, id: &str, ip: IpAddr) -> Option<Arc<ServerState>> {
        let mount = read_lock(&self.mounts).get(id).cloned()?;
        mount.visible_to(ip).then_some(mount)
    }

    fn lan_wanted(&self) -> bool {
        read_lock(&self.mounts)
            .values()
            .any(|mount| mount.lan_enabled())
    }
}

/// The accept loop and the mDNS responder, swapped as LAN sharing changes.
#[derive(Default)]
struct Control {
    listener: Option<Listening>,
    discovery: Option<Discovery>,
}

struct Listening {
    lan: bool,
    shutdown: Arc<AtomicBool>,
    join: JoinHandle<()>,
}

impl Listening {
    fn spawn(
        listener: TcpListener,
        lan: bool,
        shared: Arc<Shared>,
    ) -> std::result::Result<Self, StoreError> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let loop_shutdown = shutdown.clone();
        let join = thread::Builder::new()
            .name("naivault-http-server".to_string())
            .spawn(move || serve(listener, shared, loop_shutdown))
            .map_err(StoreError::server)?;
        Ok(Self {
            lan,
            shutdown,
            join,
        })
    }

    /// Stops accepting and waits for the loop, so the port is free to bind
    /// again on return. Connections already accepted keep their threads.
    fn stop(self, port: u16) {
        self.shutdown.store(true, Ordering::Release);
        // Wake the blocking accept call so shutdown does not need a polling
        // timer on every request. LAN listeners also accept loopback traffic.
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        let _ = TcpStream::connect_timeout(&address, Duration::from_millis(100));
        let _ = self.join.join();
    }
}

struct Discovery {
    shutdown: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
    advertised_as: String,
}

impl Discovery {
    fn stop(self) {
        self.shutdown.store(true, Ordering::Release);
        if let Some(join) = self.join {
            let _ = join.join();
        }
    }
}

impl Hub {
    /// Binds loopback on the configured port (or another one, see
    /// [`HubConfig::port`]) and starts serving. Mount vaults to serve them.
    pub fn start(config: HubConfig) -> std::result::Result<Self, StoreError> {
        let listener = match config.port.filter(|port| *port != 0) {
            Some(port) => TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                .or_else(|_| TcpListener::bind((Ipv4Addr::LOCALHOST, 0))),
            None => TcpListener::bind((Ipv4Addr::LOCALHOST, 0)),
        }
        .map_err(StoreError::server)?;
        let port = listener.local_addr().map_err(StoreError::server)?.port();
        let shared = Arc::new(Shared {
            instance_id: auth::random_id(),
            computer_name: computer_name(),
            mounts: RwLock::new(HashMap::new()),
            connections: Arc::new(Connections::default()),
            events: config.events,
        });
        let listening = Listening::spawn(listener, false, shared.clone())?;
        Ok(Self(Arc::new(HubInner {
            shared,
            port,
            control: Mutex::new(Control {
                listener: Some(listening),
                discovery: None,
            }),
        })))
    }

    pub fn port(&self) -> u16 {
        self.0.port
    }

    pub fn downgrade(&self) -> WeakHub {
        WeakHub(Arc::downgrade(&self.0))
    }

    /// Serves `store` on this hub until the returned mount is dropped.
    pub fn mount(
        &self,
        store: Arc<Mutex<Option<Vault>>>,
        config: MountConfig,
    ) -> std::result::Result<VaultMount, StoreError> {
        let policy = AccessPolicy::from_config(&config)?;
        let (vault_id, pairing_required) = {
            let mut guard = store
                .lock()
                .map_err(|_| StoreError::Internal("vault mutex poisoned"))?;
            let vault = guard.as_mut().ok_or(StoreError::Internal("vault closed"))?;
            let pairing_required = match config.pairing_required {
                // Best effort: a read-only vault still serves with the override.
                Some(required) => {
                    let _ = vault.set_pairing_required(required);
                    required
                }
                None => vault.pairing_required()?,
            };
            (vault.vault_id(), pairing_required)
        };
        let mount_id = auth::random_id();
        let state = Arc::new(ServerState {
            store,
            readers: ReaderPool::default(),
            auth: Auth::new(mount_id.clone(), config.password, pairing_required),
            vault_id,
            policy: RwLock::new(policy),
            changes: ChangeFeed::default(),
            events: self.0.shared.events.clone(),
            vault_file_name: config.vault_file_name,
            lan_enabled: AtomicBool::new(config.lan_enabled),
        });
        write_lock(&self.0.shared.mounts).insert(mount_id, state.clone());
        // Dropped on failure, which unmounts it again.
        let mount = VaultMount {
            hub: self.0.clone(),
            state,
        };
        if config.lan_enabled {
            self.0.reconcile()?;
        }
        Ok(mount)
    }
}

impl HubInner {
    /// Listens on the LAN and announces the hub exactly while some mount is
    /// shared, on the same port either way. The listener is swapped, not the
    /// connections: an open connection keeps working, and requests on it are
    /// checked against each vault's sharing like any other.
    fn reconcile(&self) -> std::result::Result<(), StoreError> {
        let mut control = lock(&self.control);
        let lan = self.shared.lan_wanted();
        let current = control.listener.as_ref().map(|listening| listening.lan);
        if current != Some(lan) {
            if let Some(listening) = control.listener.take() {
                listening.stop(self.port);
            }
            let (listener, bound_lan, failure) = match bind_port(lan, self.port) {
                Ok(listener) => (listener, lan, None),
                Err(error) => {
                    // Keep serving the way it did rather than going dark.
                    let previous = current.unwrap_or(false);
                    let listener = bind_port(previous, self.port).map_err(StoreError::server)?;
                    (listener, previous, Some(error))
                }
            };
            control.listener = Some(Listening::spawn(listener, bound_lan, self.shared.clone())?);
            if !bound_lan {
                // LAN peers lose the hub with their last shared vault.
                self.shared.connections.close_remote();
            }
            if let Some(error) = failure {
                return Err(StoreError::server(error));
            }
        }
        match (lan, control.discovery.is_some()) {
            (true, false) => {
                // Best effort: if the mDNS daemon or the network refuse us,
                // the hub keeps serving but stays undiscoverable.
                let shutdown = Arc::new(AtomicBool::new(false));
                let announcement = announce(self.port, &self.shared.instance_id, shutdown.clone());
                control.discovery = Some(Discovery {
                    shutdown,
                    join: announcement.join,
                    advertised_as: announcement.advertised_as,
                });
            }
            (false, true) => {
                if let Some(discovery) = control.discovery.take() {
                    discovery.stop();
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn discoverable_as(&self) -> Option<String> {
        lock(&self.control)
            .discovery
            .as_ref()
            .map(|discovery| discovery.advertised_as.clone())
    }
}

/// Binds the hub's port on the LAN or on loopback only. The port was just
/// released by the hub itself, so a short retry covers the OS catching up.
fn bind_port(lan: bool, port: u16) -> std::io::Result<TcpListener> {
    let address = if lan {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let mut attempt = 0;
    loop {
        match TcpListener::bind((address, port)) {
            Ok(listener) => return Ok(listener),
            Err(error) if attempt >= 20 => return Err(error),
            Err(_) => {
                attempt += 1;
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
}

impl Drop for HubInner {
    fn drop(&mut self) {
        let control = self
            .control
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        // Joining is what makes the guarantee real: only once these return
        // are the HTTP listener and every discovery responder socket closed,
        // so the port is rebindable the moment the hub is gone.
        if let Some(listening) = control.listener.take() {
            listening.stop(self.port);
        }
        if let Some(discovery) = control.discovery.take() {
            discovery.stop();
        }
        // No socket can register after this. Idle connections parked in a
        // read wake up immediately; pooled clients see the close instead of
        // reusing a dead server's socket.
        self.shared.connections.close_all();
    }
}

/// One vault served on a [`Hub`]. Dropping it unmounts the vault: clients get
/// `vault_not_found`, and the hub stops listening on the LAN if this was the
/// last shared vault.
pub struct VaultMount {
    hub: Arc<HubInner>,
    state: Arc<ServerState>,
}

impl VaultMount {
    /// Unmounts the vault. The actual release lives in [`Drop`]; this
    /// consuming method exists purely as an explicit call-site marker.
    pub fn stop(self) {}

    /// The id clients address this vault by.
    pub fn id(&self) -> &str {
        &self.state.auth.instance_id
    }

    pub fn info(&self) -> ServerInfo {
        let lan_enabled = self.state.lan_enabled();
        let port = self.hub.port;
        ServerInfo {
            running: true,
            mount_id: Some(self.id().to_string()),
            port: Some(port),
            local_address: Some(format!("http://127.0.0.1:{port}")),
            network_addresses: if lan_enabled {
                local_ipv4_addresses()
                    .into_iter()
                    .map(|address| format!("http://{address}:{port}"))
                    .collect()
            } else {
                Vec::new()
            },
            lan_enabled,
            auth_required: self.state.auth.password_protected(),
            auth_mode: self.state.auth.mode(),
            discoverable_as: if lan_enabled {
                self.hub.discoverable_as()
            } else {
                None
            },
        }
    }

    /// Shares the vault on the LAN or takes it back to loopback only, in
    /// place: same mount id, same owner session. Taking it back ends every
    /// client session, so a LAN device cannot keep one it opened before.
    pub fn set_lan_enabled(&self, enabled: bool) -> std::result::Result<(), StoreError> {
        let previous = self.state.lan_enabled.swap(enabled, Ordering::AcqRel);
        if previous == enabled {
            return Ok(());
        }
        if !enabled {
            self.state.auth.revoke_clients(None);
        }
        let result = self.hub.reconcile();
        if result.is_err() && enabled {
            self.state.lan_enabled.store(false, Ordering::Release);
            let _ = self.hub.reconcile();
        }
        result
    }

    /// The owner session's id and key, which the embedding host uses to act
    /// on its own vault without a handshake. Handed out once: a second holder
    /// would reuse the session's nonces, so later calls get `None`.
    pub fn take_owner_credentials(&self) -> Option<(String, Zeroizing<[u8; KEY_LEN]>)> {
        self.state.auth.take_owner_credentials()
    }

    /// The pairing switch and, while pairing is on, the current code.
    pub fn pairing_status(&self) -> PairingStatus {
        self.state.auth.pairing_status(Instant::now())
    }

    /// Turns "require pairing code" on or off for an open vault and stores
    /// the choice in the vault. Turning it on ends every client session, so
    /// devices that joined without a code must pair.
    pub fn set_pairing_required(&self, required: bool) -> std::result::Result<(), StoreError> {
        if self.state.auth.password_protected() {
            return Err(StoreError::InvalidMetadata(
                "password vaults do not use pairing codes",
            ));
        }
        with_store(&self.state, |store| store.set_pairing_required(required))?;
        self.state
            .auth
            .set_pairing_required(required, Instant::now());
        Ok(())
    }

    pub fn paired_devices(&self) -> std::result::Result<Vec<PairedDeviceRecord>, StoreError> {
        with_store(&self.state, |store| store.list_paired_devices())
    }

    /// Forgets a paired device and ends its sessions at once.
    pub fn remove_paired_device(&self, device_id: &str) -> std::result::Result<bool, StoreError> {
        let removed = with_store(&self.state, |store| store.remove_paired_device(device_id))?;
        self.state.auth.revoke_device(device_id);
        Ok(removed)
    }

    /// Replaces the access policy in place: the mount id and sessions stay
    /// exactly as clients know them.
    pub fn update_access(
        &self,
        default_access: &str,
        item_rules: &[ServerAccessRule],
    ) -> std::result::Result<(), StoreError> {
        let policy = AccessPolicy::from_parts(default_access, item_rules)?;
        self.state.set_policy(policy);
        Ok(())
    }
}

impl Drop for VaultMount {
    fn drop(&mut self) {
        write_lock(&self.hub.shared.mounts).remove(self.id());
        // Long polls parked on this vault answer now instead of at their
        // timeout; their next request finds the vault gone.
        self.state.changes.close();
        // Drop every pooled/in-flight VaultReader before returning so the
        // embedder can close the container immediately with active_readers == 0.
        self.state.readers.close_and_drain();
        let _ = self.hub.reconcile();
    }
}

/// Events a running server emits for hosts that want live status (the CLI
/// dashboard). Nothing subscribes by default; the channel simply fills to its
/// bound and drops events, so the request hot path never blocks.
#[derive(Debug, Clone)]
pub enum ServerEvent {
    /// A client completed a handshake and holds a session. `client` labels
    /// the socket, e.g. `127.0.0.1:50123`; `vault` is the vault's file name.
    Authenticated {
        client: String,
        vault: Option<String>,
    },
    /// One served request: method, path, HTTP status, response bytes, and
    /// the vault it reached, if any.
    Request {
        method: String,
        path: String,
        status: u16,
        bytes: u64,
        client: String,
        vault: Option<String>,
    },
}

/// One mounted vault: everything a request to it needs.
pub(crate) struct ServerState {
    store: Arc<Mutex<Option<Vault>>>,
    readers: ReaderPool,
    /// Handshakes, sessions (the owner's included), rate limits and pairing.
    /// Its instance id is the mount id.
    auth: Auth,
    /// Reported by `/v1/info` so clients can key stored device credentials
    /// by vault rather than by address.
    vault_id: String,
    /// Guarded by a lock so hosts can tighten or relax access while the
    /// vault stays mounted with the same sessions.
    policy: RwLock<AccessPolicy>,
    /// Mutation cursor long-polled by `/v1/changes`.
    changes: ChangeFeed,
    /// The hub's; `None` when the host did not ask for events.
    events: Option<ServerEventSender>,
    /// Labels reported by `/v1/info` so clients can name the vault.
    vault_file_name: Option<String>,
    /// Shared on the LAN; loopback peers reach the vault either way.
    lan_enabled: AtomicBool,
}

impl ServerState {
    /// The policy `caller` is held to.
    fn policy(&self, caller: Caller) -> PolicyRef<'_> {
        match caller {
            Caller::Owner => PolicyRef::Owner,
            Caller::Client => PolicyRef::Client(
                self.policy
                    .read()
                    .unwrap_or_else(|poisoned| poisoned.into_inner()),
            ),
        }
    }

    fn set_policy(&self, policy: AccessPolicy) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }

    fn lan_enabled(&self) -> bool {
        self.lan_enabled.load(Ordering::Acquire)
    }

    fn visible_to(&self, ip: IpAddr) -> bool {
        ip.is_loopback() || self.lan_enabled()
    }

    /// The vault label events carry.
    fn label(&self) -> Option<String> {
        self.vault_file_name.clone()
    }
}

fn serve(listener: TcpListener, shared: Arc<Shared>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            // Served even when it arrives with the shutdown: it may be a real
            // client's (the wake-up connection simply closes unread).
            Ok((stream, _)) => dispatch(stream, &shared),
            Err(_) => break,
        }
    }
    // Clients already queued for this listener sent their request; closing
    // the listener would reset them. Serve them on their own threads, so
    // swapping the listener (LAN on or off) costs no request.
    if listener.set_nonblocking(true).is_ok() {
        while let Ok((stream, _)) = listener.accept() {
            dispatch(stream, &shared);
        }
    }
}

/// Hands one accepted connection to its own thread, or turns it away when
/// the hub already serves as many as it may.
fn dispatch(stream: TcpStream, shared: &Arc<Shared>) {
    // Some platforms hand out sockets as non-blocking as the listener.
    let _ = stream.set_nonblocking(false);
    let Some(connection) = shared.connections.try_register(&stream) else {
        reject_overloaded(stream);
        return;
    };
    let shared = shared.clone();
    let _ = thread::Builder::new().spawn(move || {
        let _connection = connection;
        handle_connection(stream, shared);
    });
}

fn read_lock<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn write_lock<T>(lock: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    lock.write()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Registry of open client sockets. It caps concurrent connections so slow
/// or malicious peers cannot create an unbounded number of OS threads, and
/// lets shutdown close sockets that are idling between kept-alive requests.
#[derive(Default)]
struct Connections {
    open: Mutex<HashMap<u64, TcpStream>>,
    next_id: AtomicU64,
}

impl Connections {
    fn open(&self) -> std::sync::MutexGuard<'_, HashMap<u64, TcpStream>> {
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn try_register(self: &Arc<Self>, stream: &TcpStream) -> Option<ConnectionGuard> {
        let mut open = self.open();
        if open.len() >= MAX_CONCURRENT_CONNECTIONS {
            return None;
        }
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        open.insert(id, stream.try_clone().ok()?);
        Some(ConnectionGuard {
            connections: self.clone(),
            id,
        })
    }

    fn close_all(&self) {
        for stream in self.open().values() {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// Closes every connection from beyond loopback.
    fn close_remote(&self) {
        for stream in self.open().values() {
            if stream
                .peer_addr()
                .is_ok_and(|peer| !peer.ip().is_loopback())
            {
                let _ = stream.shutdown(Shutdown::Both);
            }
        }
    }
}

/// Releases its connection slot even when request handling returns early
/// after a parse or socket error.
struct ConnectionGuard {
    connections: Arc<Connections>,
    id: u64,
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.connections.open().remove(&self.id);
    }
}

/// Reusable per-connection scratch buffers and zstd compressor, avoiding heap
/// allocations and 128 KiB zstd CCtx allocations on every keep-alive request.
struct ConnScratch {
    read_buf: Vec<u8>,
    body_buf: Vec<u8>,
    zstd_buf: Vec<u8>,
    wire_buf: Vec<u8>,
    compressor: Option<zstd::bulk::Compressor<'static>>,
}

impl ConnScratch {
    fn new() -> Self {
        Self {
            read_buf: Vec::with_capacity(8 * 1024),
            body_buf: Vec::with_capacity(32 * 1024),
            zstd_buf: Vec::new(),
            wire_buf: Vec::with_capacity(32 * 1024),
            compressor: None,
        }
    }

    fn trim_excess(&mut self) {
        for buf in [
            &mut self.read_buf,
            &mut self.body_buf,
            &mut self.zstd_buf,
            &mut self.wire_buf,
        ] {
            if buf.capacity() > MAX_RETAINED_SCRATCH_BYTES && buf.len() <= TRIMMED_SCRATCH_BYTES {
                buf.shrink_to(TRIMMED_SCRATCH_BYTES);
            }
        }
    }
}

fn reject_overloaded(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let body = error_response_body("server_busy");
    let mut wire = Vec::new();
    let _ = write_response_into(&mut stream, &mut wire, 503, CBOR, &body, None, false);
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    // Without TCP_NODELAY, Nagle plus the peer's delayed ACK stalls every
    // small response on a reused connection by tens of milliseconds.
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let peer = stream.peer_addr().ok();
    let ip = peer.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |address| address.ip());
    // Only format the peer address string when an event subscriber exists.
    let client = if shared.events.is_some() {
        peer.map(|address| address.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    } else {
        String::new()
    };
    let mut scratch = ConnScratch::new();
    loop {
        let parsed = match read_http_request(&mut stream, &mut scratch.read_buf) {
            Ok(Some(parsed)) => parsed,
            // The peer closed or idled out between requests: nothing to answer.
            Ok(None) => return,
            Err(_) => {
                if shared.events.is_some() {
                    emit_to(
                        &shared.events,
                        ServerEvent::Request {
                            method: String::new(),
                            path: String::new(),
                            status: 400,
                            bytes: 0,
                            client,
                            vault: None,
                        },
                    );
                }
                let body = error_response_body("bad_request");
                let _ = write_response_into(
                    &mut stream,
                    &mut scratch.wire_buf,
                    400,
                    CBOR,
                    &body,
                    None,
                    false,
                );
                return;
            }
        };
        let keep_alive = parsed.keep_alive;
        let request_length = parsed.request_length;
        // Each request is checked against its vault's sharing on its own, so
        // a vault taken off the LAN is gone even on a connection opened before.
        let written = match parsed.route {
            OuterRoute::Envelope => {
                let mount = parsed
                    .vault_range
                    .as_ref()
                    .and_then(|range| std::str::from_utf8(&scratch.read_buf[range.clone()]).ok())
                    .and_then(|vault| shared.mount_for(vault, ip));
                match mount {
                    Some(state) => {
                        serve_envelope(&mut stream, &parsed, &mut scratch, &state, &client)
                    }
                    None => answer_plain(
                        &mut stream,
                        &mut scratch.wire_buf,
                        &shared.events,
                        None,
                        &parsed.method_str(&scratch.read_buf),
                        &parsed.path_str(&scratch.read_buf),
                        keep_alive,
                        (404, error_response_body("vault_not_found"), None),
                        &client,
                    ),
                }
            }
            OuterRoute::Info => {
                let (status, body) = match info_route(&shared, ip) {
                    Ok(bytes) => (200, bytes),
                    Err(_) => (500, error_response_body("server_error")),
                };
                answer_plain(
                    &mut stream,
                    &mut scratch.wire_buf,
                    &shared.events,
                    None,
                    "GET",
                    "/v1/info",
                    keep_alive,
                    (status, body, None),
                    &client,
                )
            }
            OuterRoute::Handshake | OuterRoute::HandshakeConfirm => {
                let is_handshake = matches!(parsed.route, OuterRoute::Handshake);
                let body = &scratch.read_buf[parsed.body_range.clone()];
                let (state, reply) = login_route(&shared, is_handshake, body, ip, &client);
                answer_plain(
                    &mut stream,
                    &mut scratch.wire_buf,
                    &shared.events,
                    state.as_deref(),
                    "POST",
                    if is_handshake {
                        "/v1/handshake"
                    } else {
                        "/v1/handshake/confirm"
                    },
                    keep_alive,
                    reply,
                    &client,
                )
            }
            // Every data route answers only inside an envelope.
            OuterRoute::Other => answer_plain(
                &mut stream,
                &mut scratch.wire_buf,
                &shared.events,
                None,
                &parsed.method_str(&scratch.read_buf),
                &parsed.path_str(&scratch.read_buf),
                keep_alive,
                (404, error_response_body("not_found"), None),
                &client,
            ),
        };
        if scratch.read_buf.len() == request_length {
            scratch.read_buf.clear();
        } else {
            scratch.read_buf.drain(..request_length);
        }
        scratch.trim_excess();
        if written.is_err() || !keep_alive {
            return;
        }
    }
}

/// The vault a login request is for; the rest of the body is the login's.
#[derive(Deserialize)]
struct VaultSelector<'a> {
    vault: &'a str,
}

/// `/v1/handshake` and `/v1/handshake/confirm`, for the vault the body names
/// if `ip` may reach it.
fn login_route(
    shared: &Shared,
    is_handshake: bool,
    body: &[u8],
    ip: IpAddr,
    client: &str,
) -> (Option<Arc<ServerState>>, auth::PlainResponse) {
    let state = serde_cbor::from_slice::<VaultSelector<'_>>(body)
        .ok()
        .and_then(|selector| shared.mount_for(selector.vault, ip));
    let reply = match &state {
        Some(state) if is_handshake => auth::handshake_route(state, body, ip),
        Some(state) => auth::confirm_route(state, body, ip, client),
        None => (404, error_response_body("vault_not_found"), None),
    };
    (state, reply)
}

/// Writes a plaintext CBOR reply and reports it.
#[allow(clippy::too_many_arguments)]
fn answer_plain(
    stream: &mut impl Write,
    wire_buf: &mut Vec<u8>,
    events: &Option<ServerEventSender>,
    vault: Option<&ServerState>,
    method: &str,
    path: &str,
    keep_alive: bool,
    (status, body, retry_after): auth::PlainResponse,
    client: &str,
) -> std::io::Result<()> {
    if events.is_some() {
        emit_to(
            events,
            ServerEvent::Request {
                method: method.to_owned(),
                path: path.to_owned(),
                status,
                bytes: body.len() as u64,
                client: client.to_owned(),
                vault: vault.and_then(ServerState::label),
            },
        );
    }
    write_response_into(
        stream,
        wire_buf,
        status,
        CBOR,
        &body,
        retry_after,
        keep_alive,
    )
}

/// Decodes a Protocol v5 binary request envelope directly from the decrypted
/// slice with zero allocations and zero body copies:
/// `method_code (1B) || path_len (u16 BE) || path UTF-8 || raw body`.
fn decode_sealed_request(plain: &[u8]) -> Option<(EnvelopeMethod, &str, &[u8])> {
    if plain.len() < 3 {
        return None;
    }
    let method = EnvelopeMethod::from_code(plain[0])?;
    let path_len = u16::from_be_bytes([plain[1], plain[2]]) as usize;
    let path_end = 3 + path_len;
    if path_end > plain.len() {
        return None;
    }
    let target = std::str::from_utf8(&plain[3..path_end]).ok()?;
    Some((method, target, &plain[path_end..]))
}

/// `POST /v1/x`: opens the Protocol v5 binary envelope in place inside
/// `scratch.read_buf`, routes the inner request with zero body copies, and
/// seals the 4-byte binary reply head + body in place inside `scratch.wire_buf`.
/// Only a missing session or an envelope that fails authentication is answered
/// in plaintext (401 `session`), which tells the client to handshake again.
fn serve_envelope(
    stream: &mut impl Write,
    parsed: &ParsedHttp,
    scratch: &mut ConnScratch,
    state: &ServerState,
    client: &str,
) -> std::io::Result<()> {
    let keep_alive = parsed.keep_alive;
    let session = parsed
        .session_range
        .as_ref()
        .and_then(|range| std::str::from_utf8(&scratch.read_buf[range.clone()]).ok())
        .and_then(|id| state.auth.session(id, Instant::now()));
    let opened = session.and_then(|session| {
        let (counter, rel_plain) = session
            .open_request(&mut scratch.read_buf[parsed.body_range.clone()])
            .ok()?;
        let abs_start = parsed.body_range.start + rel_plain.start;
        let abs_end = parsed.body_range.start + rel_plain.end;
        // Validate framing before committing to routing.
        decode_sealed_request(&scratch.read_buf[abs_start..abs_end])?;
        Some((session, counter, abs_start..abs_end))
    });
    let Some((session, counter, plain_range)) = opened else {
        if state.events.is_some() {
            emit(
                state,
                ServerEvent::Request {
                    method: parsed.method_str(&scratch.read_buf).into_owned(),
                    path: parsed.path_str(&scratch.read_buf).into_owned(),
                    status: 401,
                    bytes: 0,
                    client: client.to_owned(),
                    vault: state.label(),
                },
            );
        }
        let body = error_response_body("session");
        return write_response_into(
            stream,
            &mut scratch.wire_buf,
            401,
            CBOR,
            &body,
            None,
            keep_alive,
        );
    };

    let (method, target, inner_body) =
        decode_sealed_request(&scratch.read_buf[plain_range]).expect("validated above");
    let (path, raw_query) = target.split_once('?').unwrap_or((target, ""));
    let query = QueryParams(raw_query);

    scratch.body_buf.clear();
    let (status, content_type) = route(
        method,
        path,
        query,
        inner_body,
        state,
        session.caller,
        &mut scratch.body_buf,
    );
    let zstd = compress_in_place(
        content_type,
        &scratch.body_buf,
        &mut scratch.zstd_buf,
        &mut scratch.compressor,
        session.zstd,
    );
    let reply_body = if zstd {
        scratch.zstd_buf.as_slice()
    } else {
        scratch.body_buf.as_slice()
    };

    if state.events.is_some() {
        emit(
            state,
            ServerEvent::Request {
                method: method.as_str().to_owned(),
                path: path.to_owned(),
                status,
                bytes: reply_body.len() as u64,
                client: client.to_owned(),
                vault: state.label(),
            },
        );
    }

    // One reusable buffer: HTTP head, 4-byte binary reply head, body, GCM tag.
    let sealed_len = 4 + reply_body.len() + TAG_LEN;
    scratch.wire_buf.clear();
    scratch.wire_buf.reserve(160 + sealed_len);
    write_response_head(
        &mut scratch.wire_buf,
        200,
        ENVELOPE,
        sealed_len,
        None,
        keep_alive,
    );
    let from = scratch.wire_buf.len();
    scratch.wire_buf.extend_from_slice(&[
        (status >> 8) as u8,
        status as u8,
        u8::from(zstd),
        content_type as u8,
    ]);
    scratch.wire_buf.extend_from_slice(reply_body);
    session.seal_response(counter, &mut scratch.wire_buf, from);
    stream.write_all(&scratch.wire_buf)
}

/// Applies the optional zstd encoding of a session that negotiated it, reusing
/// the connection's zstd compressor and output buffer. Returns `true` when
/// `zstd_buf` holds a smaller compressed body.
fn compress_in_place(
    content_type: ContentType,
    body: &[u8],
    zstd_buf: &mut Vec<u8>,
    compressor: &mut Option<zstd::bulk::Compressor<'static>>,
    accepts_zstd: bool,
) -> bool {
    if !accepts_zstd || content_type != ContentType::Cbor || body.len() < ZSTD_MIN_BYTES {
        return false;
    }
    let comp = match compressor {
        Some(c) => c,
        None => match zstd::bulk::Compressor::new(3) {
            Ok(c) => compressor.insert(c),
            Err(_) => return false,
        },
    };
    let bound = zstd::zstd_safe::compress_bound(body.len());
    zstd_buf.clear();
    zstd_buf.reserve(bound);
    matches!(
        comp.compress_to_buffer(body, zstd_buf),
        Ok(written) if written < body.len()
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OuterRoute {
    Envelope,
    Info,
    Handshake,
    HandshakeConfirm,
    Other,
}

/// Zero-allocation parsed HTTP/1.x request referencing slices inside `read_buf`.
struct ParsedHttp {
    route: OuterRoute,
    method_range: Range<usize>,
    path_range: Range<usize>,
    session_range: Option<Range<usize>>,
    vault_range: Option<Range<usize>>,
    body_range: Range<usize>,
    request_length: usize,
    keep_alive: bool,
}

impl ParsedHttp {
    fn method_str<'a>(&self, buf: &'a [u8]) -> Cow<'a, str> {
        String::from_utf8_lossy(&buf[self.method_range.clone()])
    }

    fn path_str<'a>(&self, buf: &'a [u8]) -> Cow<'a, str> {
        String::from_utf8_lossy(&buf[self.path_range.clone()])
    }
}

/// Borrowed view over an HTTP query string (`a=1&b=2`). Avoids allocating a
/// `HashMap<String, String>` on every request; values without `%` or `+` borrow
/// straight from the decrypted request buffer.
#[derive(Clone, Copy)]
struct QueryParams<'a>(&'a str);

impl<'a> QueryParams<'a> {
    fn get(&self, wanted: &str) -> Option<Cow<'a, str>> {
        if self.0.is_empty() {
            return None;
        }
        let mut found = None;
        for part in self.0.split('&') {
            if part.is_empty() {
                continue;
            }
            let (raw_key, raw_val) = part.split_once('=').unwrap_or((part, ""));
            let key = percent_decode_cow(raw_key);
            if key.as_ref() == wanted {
                found = Some(percent_decode_cow(raw_val));
            }
        }
        found
    }

    fn comma_list(&self, key: &str) -> Option<Vec<String>> {
        self.get(key).map(|raw| {
            raw.split(',')
                .filter(|id| !id.is_empty())
                .map(ToOwned::to_owned)
                .collect()
        })
    }
}

fn invalid(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

/// Reads the next request off a kept-alive connection into `buffer` with zero
/// `HashMap` or body copy allocations. `buffer` carries pipelined bytes across
/// calls. `Ok(None)` means the peer closed or idled out cleanly.
fn read_http_request(
    stream: &mut impl Read,
    buffer: &mut Vec<u8>,
) -> std::io::Result<Option<ParsedHttp>> {
    let mut chunk = [0_u8; 4096];
    let mut search_from = 0;
    let header_end = loop {
        if let Some(index) = buffer[search_from..]
            .windows(4)
            .position(|value| value == b"\r\n\r\n")
        {
            break search_from + index + 4;
        }
        if buffer.len() > MAX_HEADER_BYTES {
            return Err(invalid("headers too large"));
        }
        // The delimiter can straddle two reads, so retain the final three
        // bytes in the next search while avoiding a quadratic full rescan.
        search_from = buffer.len().saturating_sub(3);
        let count = match stream.read(&mut chunk) {
            Ok(0) if buffer.is_empty() => return Ok(None),
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "headers",
                ));
            }
            Ok(count) => count,
            Err(error)
                if buffer.is_empty()
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        buffer.extend_from_slice(&chunk[..count]);
    };
    if header_end > MAX_HEADER_BYTES {
        return Err(invalid("headers too large"));
    }
    let base_ptr = buffer.as_ptr() as usize;
    let slice_range = |s: &str| -> Range<usize> {
        let start = s.as_ptr() as usize - base_ptr;
        start..start + s.len()
    };

    let (route, method_range, path_range, session_range, vault_range, content_length, keep_alive) = {
        let header_text =
            std::str::from_utf8(&buffer[..header_end]).map_err(|_| invalid("header utf8"))?;
        let mut lines = header_text.split("\r\n");
        let start = lines.next().ok_or_else(|| invalid("request line"))?;
        let mut start_parts = start.split_whitespace();
        let method = start_parts.next().unwrap_or_default();
        let target = start_parts.next().unwrap_or_default();
        let version = start_parts.next().unwrap_or_default();
        if method.is_empty()
            || target.is_empty()
            || !version.starts_with("HTTP/")
            || start_parts.next().is_some()
        {
            return Err(invalid("request line"));
        }
        let http_10 = version == "HTTP/1.0";
        let (path, _) = target.split_once('?').unwrap_or((target, ""));
        let route = match (method, path) {
            ("POST", "/v1/x") => OuterRoute::Envelope,
            ("GET", "/v1/info") => OuterRoute::Info,
            ("POST", "/v1/handshake") => OuterRoute::Handshake,
            ("POST", "/v1/handshake/confirm") => OuterRoute::HandshakeConfirm,
            _ => OuterRoute::Other,
        };

        let mut content_length: Option<usize> = None;
        let mut conn_close = false;
        let mut conn_keep_alive = false;
        let mut session_range = None;
        let mut vault_range = None;

        for line in lines.filter(|line| !line.is_empty()) {
            let Some((name, value)) = line.split_once(':') else {
                return Err(invalid("malformed header"));
            };
            let name = name.trim();
            if name.is_empty() {
                return Err(invalid("duplicate or empty header"));
            }
            let value = value.trim();
            if name.eq_ignore_ascii_case("content-length") {
                if content_length.is_some() {
                    return Err(invalid("duplicate or empty header"));
                }
                content_length = Some(
                    value
                        .parse::<usize>()
                        .map_err(|_| invalid("content length"))?,
                );
            } else if name.eq_ignore_ascii_case("transfer-encoding") {
                return Err(invalid("transfer encoding unsupported"));
            } else if name.eq_ignore_ascii_case("connection") {
                for part in value.split(',') {
                    let part = part.trim();
                    if part.eq_ignore_ascii_case("close") {
                        conn_close = true;
                    } else if part.eq_ignore_ascii_case("keep-alive") {
                        conn_keep_alive = true;
                    }
                }
            } else if name.eq_ignore_ascii_case("x-session") {
                session_range = Some(slice_range(value));
            } else if name.eq_ignore_ascii_case("x-vault") {
                vault_range = Some(slice_range(value));
            }
        }
        let keep_alive = if http_10 {
            conn_keep_alive
        } else {
            !conn_close
        };
        (
            route,
            slice_range(method),
            slice_range(path),
            session_range,
            vault_range,
            content_length.unwrap_or(0),
            keep_alive,
        )
    };

    let request_length = header_end
        .checked_add(content_length)
        .ok_or_else(|| invalid("request too large"))?;
    if request_length > MAX_REQUEST_BYTES {
        return Err(invalid("too large"));
    }
    // Read the rest of the body straight into place; reading exactly this
    // much never swallows the start of a pipelined next request.
    if buffer.len() < request_length {
        let filled = buffer.len();
        buffer.resize(request_length, 0);
        stream.read_exact(&mut buffer[filled..])?;
    }
    Ok(Some(ParsedHttp {
        route,
        method_range,
        path_range,
        session_range,
        vault_range,
        body_range: header_end..request_length,
        request_length,
        keep_alive,
    }))
}

/// Splits a URL path into up to 5 non-empty segments without heap allocation.
fn split_path(path: &str) -> ([&str; 5], usize) {
    let mut segs = [""; 5];
    let mut count = 0;
    for part in path.trim_start_matches('/').split('/') {
        if count == segs.len() {
            return (segs, 6);
        }
        segs[count] = part;
        count += 1;
    }
    (segs, count)
}

/// The data routes, reached only through an opened `/v1/x` envelope. Writes
/// response bytes directly into `out`.
fn route(
    method: EnvelopeMethod,
    path: &str,
    query: QueryParams<'_>,
    body: &[u8],
    state: &ServerState,
    caller: Caller,
    out: &mut Vec<u8>,
) -> Response {
    let (segs, seg_count) = split_path(path);
    let segments = if seg_count <= segs.len() {
        &segs[..seg_count]
    } else {
        &[]
    };
    let result: std::result::Result<Response, StoreError> = match (method, segments) {
        (EnvelopeMethod::Post, ["v1", "images"]) => {
            if !state.policy(caller).can_write_vault() {
                Err(StoreError::WriteDenied)
            } else {
                handle_insert_image(state, body, out)
            }
        }
        (EnvelopeMethod::Post, ["v1", "categories"]) => write_route(state, caller, |store| {
            #[derive(Deserialize)]
            struct CategoryRequest<'a> {
                #[serde(borrow)]
                title: Cow<'a, str>,
            }
            let req: CategoryRequest<'_> = decode(body)?;
            cbor_into(
                out,
                &CategoryId {
                    category_id: store.add_category(&req.title)?,
                },
            )
        }),
        (EnvelopeMethod::Delete, ["v1", "images", id]) => write_route(state, caller, |store| {
            cbor_into(
                out,
                &Deleted {
                    deleted: store.delete_image(id)?,
                },
            )
        }),
        (EnvelopeMethod::Delete, ["v1", "categories", id]) => write_route(state, caller, |store| {
            cbor_into(
                out,
                &Deleted {
                    deleted: store.delete_category(id)?,
                },
            )
        }),
        (EnvelopeMethod::Post, ["v1", "images", image_id, "categories"]) => {
            write_route(state, caller, |store| {
                let req: CategoryId = decode(body)?;
                store.assign_image_to_category(image_id, &req.category_id)?;
                #[derive(Serialize)]
                struct Assigned {
                    assigned: bool,
                }
                cbor_into(out, &Assigned { assigned: true })
            })
        }
        (EnvelopeMethod::Get, ["v1", "items"]) => {
            with_store(state, |store| load_items(store, query)).and_then(|mut page| {
                let policy = state.policy(caller);
                if !policy.is_unrestricted() {
                    filter_compact_page(&policy, &mut page);
                }
                cbor_into(out, &page)
            })
        }
        (EnvelopeMethod::Get, ["v1", "categories"]) => {
            // Category rows currently expose aggregate counts without their
            // member IDs. Until ACL predicates move into SQL, suppress this
            // aggregate under a restrictive item policy rather than leak it.
            if state.policy(caller).is_unrestricted() {
                with_reader(state, VaultReader::load_categories)
                    .and_then(|categories| cbor_into(out, &categories))
            } else {
                cbor_into(out, &Vec::<CategoryRecord>::new())
            }
        }
        // Tags as (text, type, image count) tuples; a tag's images load on
        // demand from `/v1/tags/images`, so this list stays small.
        (EnvelopeMethod::Get, ["v1", "tags"]) => {
            let policy = state.policy(caller);
            with_store(state, |store| {
                if policy.is_unrestricted() {
                    store.load_tag_counts(|_| true)
                } else {
                    store.load_tag_counts(|image_id| {
                        policy.permits_item(image_id, RemotePermission::Read)
                    })
                }
            })
            .and_then(|tags| cbor_into(out, &tags))
        }
        // The ids of one tag's images, newest first.
        (EnvelopeMethod::Get, ["v1", "tags", "images"]) => {
            let (Some(caption_type), Some(text)) = (query.get("type"), query.get("text")) else {
                return error_into(out, 400, "bad_request");
            };
            with_store(state, |store| {
                store.find_image_ids_by_caption(&caption_type, &text)
            })
            .and_then(|mut ids| {
                let policy = state.policy(caller);
                if !policy.is_unrestricted() {
                    ids.retain(|id| policy.permits_item(id, RemotePermission::Read));
                }
                cbor_into(out, &ids)
            })
        }
        (EnvelopeMethod::Get, ["v1", "changes"]) => changes_route(state, query, out),
        (EnvelopeMethod::Get, ["v1", "images", id, "metadata"])
            if is_readable(state, caller, id) =>
        {
            with_reader(state, |reader| reader.load_image_metadata_json(id)).and_then(|json| {
                match json {
                    // The stored JSON text travels verbatim as a CBOR string: clients
                    // re-embed it in PNGs, so key order and spacing must survive.
                    Some(json) => cbor_into(out, &json),
                    None => Ok(error_into(out, 404, "not_found")),
                }
            })
        }
        (EnvelopeMethod::Get, ["v1", "images", id, "thumbnail"])
            if is_readable(state, caller, id) =>
        {
            with_reader(state, |reader| reader.load_thumbnail_into(id, out)).map(|found| {
                if found {
                    (200, ContentType::sniff_image(out))
                } else {
                    error_into(out, 404, "not_found")
                }
            })
        }
        // One image's captions in the store's order, as (type, texts) runs.
        (EnvelopeMethod::Get, ["v1", "images", id, "captions"])
            if is_readable(state, caller, id) =>
        {
            with_store(state, |store| store.load_image_captions(id)).and_then(|captions| {
                let mut runs: Vec<(String, Vec<String>)> = Vec::new();
                for caption in captions {
                    match runs.last_mut() {
                        Some((caption_type, texts)) if *caption_type == caption.caption_type => {
                            texts.push(caption.text)
                        }
                        _ => runs.push((caption.caption_type, vec![caption.text])),
                    }
                }
                cbor_into(out, &runs)
            })
        }
        (EnvelopeMethod::Get, ["v1", "images", id, "full"]) if is_readable(state, caller, id) => {
            let with_metadata = query
                .get("withMetadata")
                .is_some_and(|v| v.as_ref() == "1" || v.eq_ignore_ascii_case("true"));
            with_reader(state, |reader| {
                let (mime, _) = reader.load_full_image_export_into(id, with_metadata, out)?;
                Ok((200, ContentType::from_mime(&mime)))
            })
        }
        _ => Ok(error_into(out, 404, "not_found")),
    };
    match result {
        Ok(response) => response,
        // Client faults get distinct statuses so remote backends can show
        // actionable messages instead of a generic server error.
        Err(StoreError::WriteDenied) => error_into(out, 403, "forbidden"),
        Err(StoreError::InvalidMetadata(_)) => error_into(out, 400, "bad_request"),
        Err(error) if error.is_read_only() => error_into(out, 409, "read_only_vault"),
        Err(_) => error_into(out, 500, "server_error"),
    }
}

/// Parses metadata and compresses payloads completely OUTSIDE the vault writer
/// mutex, borrowing image/thumbnail bytes zero-copy from the decrypted request
/// buffer, then acquires the mutex only for the fast NVLHD commit.
fn handle_insert_image(
    state: &ServerState,
    body: &[u8],
    out: &mut Vec<u8>,
) -> std::result::Result<Response, StoreError> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct InsertRequest<'a> {
        #[serde(borrow)]
        image_id: Option<Cow<'a, str>>,
        #[serde(borrow)]
        metadata_comment_json: Cow<'a, str>,
        #[serde(borrow)]
        image_type: Cow<'a, str>,
        #[serde(borrow, with = "serde_bytes")]
        image: &'a [u8],
        #[serde(borrow, with = "serde_bytes")]
        thumbnail: &'a [u8],
        created_at: Option<i64>,
    }
    let req: InsertRequest<'_> = decode(body)?;
    let algorithm = with_store(state, |store| store.configured_compression())?;
    let prepared = PreparedImage::new(
        ImageInput {
            id: req.image_id.as_deref(),
            metadata_comment_json: &req.metadata_comment_json,
            image_type: &req.image_type,
            image_bytes: req.image,
            thumbnail_bytes: req.thumbnail,
            created_at: req.created_at,
        },
        algorithm,
    )?;
    let image_id = with_store(state, |store| store.insert_prepared(prepared))?;
    state.changes.publish();
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Inserted {
        image_id: String,
    }
    cbor_into(out, &Inserted { image_id })
}

/// Filters hidden rows out of a [`CompactThumbnailPage`] and re-indexes
/// `categories` so hidden rows never leak their category titles.
fn filter_compact_page(policy: &AccessPolicy, page: &mut CompactThumbnailPage) {
    retain_readable(
        policy,
        &mut page.items,
        &mut page.total,
        &mut page.next_offset,
        |item| &item.0,
    );
    let mut cat_remap: Vec<Option<u32>> = vec![None; page.categories.len()];
    let mut new_cats: Vec<(String, String)> = Vec::new();
    for item in &mut page.items {
        for idx in &mut item.4 {
            let old = *idx as usize;
            let mapped = match cat_remap[old] {
                Some(m) => m,
                None => {
                    let m = new_cats.len() as u32;
                    cat_remap[old] = Some(m);
                    new_cats.push(std::mem::take(&mut page.categories[old]));
                    m
                }
            };
            *idx = mapped;
        }
    }
    page.categories = new_cats;
}

/// `GET /v1/items`: one wire-compact page of gallery rows, by `ids` (in that
/// order) or by the date/category/caption/search filters, without image bytes.
fn load_items(
    store: &Vault,
    query: QueryParams<'_>,
) -> std::result::Result<CompactThumbnailPage, StoreError> {
    let (limit, offset, category) = page_params(query)?;
    match query.comma_list("ids") {
        Some(ids) => store.load_compact_thumbnail_summary_by_ids(&ids, limit, offset),
        None => store.load_compact_thumbnail_summary(
            &summary_filter(query)?,
            limit,
            offset,
            category.as_deref(),
        ),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CategoryId {
    category_id: String,
}

#[derive(Serialize)]
struct Deleted {
    deleted: bool,
}

/// `GET /v1/info`: the hub and the vaults `ip` may reach, unauthenticated.
fn info_route(shared: &Shared, ip: IpAddr) -> std::result::Result<Vec<u8>, StoreError> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct Info<'a> {
        protocol_version: u8,
        instance_id: &'a str,
        computer_name: &'a str,
        vaults: Vec<VaultInfo>,
    }
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct VaultInfo {
        /// The mount id: what the handshake and `x-vault` name.
        id: String,
        vault_id: String,
        auth_required: bool,
        auth_mode: &'static str,
        mode: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        file_name: Option<String>,
    }
    let mut vaults: Vec<VaultInfo> = read_lock(&shared.mounts)
        .values()
        .filter(|state| state.visible_to(ip))
        .map(|state| {
            // `mode` describes what LAN clients may do; the owner always writes.
            let writable = state.policy(Caller::Client).can_write_vault();
            VaultInfo {
                id: state.auth.instance_id.clone(),
                vault_id: state.vault_id.clone(),
                auth_required: state.auth.password_protected(),
                auth_mode: state.auth.mode().as_str(),
                mode: if writable { "write" } else { "read" },
                file_name: state.vault_file_name.clone(),
            }
        })
        .collect();
    vaults.sort_by(|left, right| (&left.file_name, &left.id).cmp(&(&right.file_name, &right.id)));
    serde_cbor::to_vec(&Info {
        protocol_version: PROTOCOL_VERSION,
        instance_id: &shared.instance_id,
        computer_name: &shared.computer_name,
        vaults,
    })
    .map_err(|_| StoreError::Internal("cbor encode"))
}

/// Drops rows the item policy hides from a page. We deliberately avoid
/// reporting hidden rows, so the total collapses to what is visible and
/// paging stops; a later SQL ACL table will make the counters exact.
fn retain_readable<T>(
    policy: &AccessPolicy,
    items: &mut Vec<T>,
    total: &mut usize,
    next_offset: &mut Option<usize>,
    id: impl Fn(&T) -> &str,
) {
    if policy.is_unrestricted() {
        return;
    }
    items.retain(|item| policy.permits_item(id(item), RemotePermission::Read));
    *total = items.len();
    *next_offset = None;
}

fn is_readable(state: &ServerState, caller: Caller, id: &str) -> bool {
    !id.is_empty()
        && state
            .policy(caller)
            .permits_item(id, RemotePermission::Read)
}

/// Gates mutation routes behind the vault-level write permission: LAN
/// clients get it only under the read/write access policy, the owner always.
fn write_route<T>(
    state: &ServerState,
    caller: Caller,
    action: impl FnOnce(&mut Vault) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    if !state.policy(caller).can_write_vault() {
        return Err(StoreError::WriteDenied);
    }
    // Only committed mutations move the change cursor; failed requests must
    // not wake every watcher into a pointless refetch.
    let result = with_store(state, action);
    if result.is_ok() {
        state.changes.publish();
    }
    result
}

/// Long-poll endpoint backing realtime cache refreshes. A request without
/// `since` answers immediately with the current cursor so clients can
/// establish a baseline; with `since` it blocks until anything mutates or
/// `timeoutMs` elapses, whichever comes first.
fn changes_route(
    state: &ServerState,
    query: QueryParams<'_>,
    out: &mut Vec<u8>,
) -> std::result::Result<Response, StoreError> {
    const MAX_POLL_MS: u64 = 60_000;
    #[derive(Serialize)]
    struct Changes {
        cursor: u64,
    }
    let since = query.get("since").and_then(|raw| raw.parse::<u64>().ok());
    let timeout_ms = query
        .get("timeoutMs")
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(25_000)
        .min(MAX_POLL_MS);
    let cursor = match since {
        None => state.changes.current(),
        Some(since) => state
            .changes
            .wait_after(since, Duration::from_millis(timeout_ms)),
    };
    cbor_into(out, &Changes { cursor })
}

/// Runs `action` on a concurrent pooled [`VaultReader`] without taking the
/// vault writer mutex (except on the lazy first open of each reader handle).
pub(crate) fn with_reader<T>(
    state: &ServerState,
    action: impl FnOnce(&VaultReader) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    let reader = state.readers.acquire(&state.store)?;
    action(&reader)
}

/// Runs `action` under the store lock. Used for mutations and in-memory
/// `ReadCache`-backed queries.
fn with_store<T>(
    state: &ServerState,
    action: impl FnOnce(&mut Vault) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    let mut guard = state
        .store
        .lock()
        .map_err(|_| StoreError::Internal("vault mutex poisoned"))?;
    let store = guard.as_mut().ok_or(StoreError::Internal("vault closed"))?;
    action(store)
}

fn page_params<'a>(
    query: QueryParams<'a>,
) -> std::result::Result<(usize, usize, Option<Cow<'a, str>>), StoreError> {
    let parse = |key: &str, default: usize| -> std::result::Result<usize, StoreError> {
        query.get(key).map_or(Ok(default), |value| {
            value
                .parse()
                .map_err(|_| StoreError::InvalidMetadata("page parameter"))
        })
    };
    Ok((
        parse("limit", 100)?.clamp(1, 1000),
        parse("offset", 0)?,
        query.get("categoryId"),
    ))
}

/// The store rejects a caption type without text (or the reverse) as
/// invalid, which answers 400 like any other malformed filter. `search` is a
/// case-insensitive substring of any caption or category title.
fn summary_filter(
    query: QueryParams<'_>,
) -> std::result::Result<ThumbnailSummaryFilter, StoreError> {
    let sort = match query.get("sort").as_deref().unwrap_or("newest") {
        "newest" => ThumbnailSummarySort::Newest,
        "oldest" => ThumbnailSummarySort::Oldest,
        "caption_asc" => ThumbnailSummarySort::CaptionAsc,
        "caption_desc" => ThumbnailSummarySort::CaptionDesc,
        _ => return Err(StoreError::InvalidMetadata("summary sort")),
    };
    let category_mode = match query.get("categoryMode").as_deref().unwrap_or("any") {
        "any" => ThumbnailSummaryCategoryMode::Any,
        "categorized" => ThumbnailSummaryCategoryMode::Categorized,
        "uncategorized" => ThumbnailSummaryCategoryMode::Uncategorized,
        "selected_any" => ThumbnailSummaryCategoryMode::SelectedAny,
        "selected_all" => ThumbnailSummaryCategoryMode::SelectedAll,
        _ => return Err(StoreError::InvalidMetadata("summary category mode")),
    };
    let min_created_at = query
        .get("minCreatedAt")
        .map(|value| value.parse::<i64>())
        .transpose()
        .map_err(|_| StoreError::InvalidMetadata("summary minimum date"))?;
    let caption = match (query.get("captionType"), query.get("captionText")) {
        (Some(caption_type), Some(text)) => Some(CaptionFilter {
            caption_type: caption_type.into_owned(),
            text: text.into_owned(),
        }),
        (None, None) => None,
        _ => {
            return Err(StoreError::InvalidMetadata(
                "caption type and text must be provided together",
            ));
        }
    };
    Ok(ThumbnailSummaryFilter {
        min_created_at,
        sort,
        category_mode,
        category_ids: query.comma_list("categoryIds").unwrap_or_default(),
        caption,
        search: query.get("search").map(Cow::into_owned),
    })
}

fn decode<'de, T: Deserialize<'de>>(body: &'de [u8]) -> std::result::Result<T, StoreError> {
    serde_cbor::from_slice(body).map_err(|_| StoreError::InvalidMetadata("request body"))
}

fn cbor_into(
    out: &mut Vec<u8>,
    value: &impl Serialize,
) -> std::result::Result<Response, StoreError> {
    out.clear();
    serde_cbor::to_writer(out, value)
        .map(|()| (200, ContentType::Cbor))
        .map_err(|_| StoreError::Internal("cbor encode"))
}

fn error_into(out: &mut Vec<u8>, status: u16, code: &str) -> Response {
    #[derive(Serialize)]
    struct Error<'a> {
        error: &'a str,
    }
    out.clear();
    let _ = serde_cbor::to_writer(out, &Error { error: code });
    (status, ContentType::Cbor)
}

/// The CBOR `{error: code}` body of every error reply.
pub(crate) fn error_response_body(code: &str) -> Vec<u8> {
    #[derive(Serialize)]
    struct Error<'a> {
        error: &'a str,
    }
    // Encoding a one-field struct into a Vec cannot fail.
    serde_cbor::to_vec(&Error { error: code }).unwrap_or_default()
}

/// Writes the status line, headers, and body as one buffer: with Nagle off,
/// separate writes would leave as separate segments.
fn write_response_into(
    stream: &mut impl Write,
    wire_buf: &mut Vec<u8>,
    status: u16,
    content_type: &str,
    body: &[u8],
    retry_after: Option<u64>,
    keep_alive: bool,
) -> std::io::Result<()> {
    wire_buf.clear();
    wire_buf.reserve(160 + body.len());
    write_response_head(
        wire_buf,
        status,
        content_type,
        body.len(),
        retry_after,
        keep_alive,
    );
    wire_buf.extend_from_slice(body);
    stream.write_all(wire_buf)
}

/// Appends status line and headers directly into `out` without allocating a
/// `String`. `retry_after` (seconds) goes on 429s.
fn write_response_head(
    out: &mut Vec<u8>,
    status: u16,
    content_type: &str,
    content_length: usize,
    retry_after: Option<u64>,
    keep_alive: bool,
) {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        409 => "Conflict",
        429 => "Too Many Requests",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    let connection = if keep_alive { "keep-alive" } else { "close" };
    let _ = write!(
        out,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nConnection: {connection}\r\n"
    );
    if let Some(seconds) = retry_after {
        let _ = write!(out, "Retry-After: {seconds}\r\n");
    }
    out.extend_from_slice(b"\r\n");
}

fn percent_decode_cow(value: &str) -> Cow<'_, str> {
    if !value.as_bytes().iter().any(|&b| b == b'%' || b == b'+') {
        return Cow::Borrowed(value);
    }
    let mut out = Vec::with_capacity(value.len());
    let bytes = value.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            out.push(high * 16 + low);
            index += 3;
            continue;
        }
        out.push(if bytes[index] == b'+' {
            b' '
        } else {
            bytes[index]
        });
        index += 1;
    }
    Cow::Owned(String::from_utf8_lossy(&out).into_owned())
}

fn hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'a'..=b'f' => Some(value - b'a' + 10),
        b'A'..=b'F' => Some(value - b'A' + 10),
        _ => None,
    }
}

fn local_ipv4_addresses() -> Vec<IpAddr> {
    // Connecting a UDP socket does not send traffic, but lets the OS select the
    // interface that would reach the LAN. The loopback address is presented
    // separately in `local_address`.
    let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
        return Vec::new();
    };
    if socket.connect((Ipv4Addr::new(192, 0, 2, 1), 80)).is_ok()
        && let Ok(SocketAddr::V4(address)) = socket.local_addr()
        && !address.ip().is_loopback()
    {
        return vec![IpAddr::V4(*address.ip())];
    }
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use naivault_vault::LockMode;
    use serde_json::json;
    use std::io::Cursor;
    use std::time::Instant;
    use tempfile::tempdir;

    #[test]
    fn request_parser_reads_a_body_when_headers_cross_the_read_buffer_boundary() {
        let padding = "a".repeat(4_060);
        let wire = format!(
            "POST /v1/handshake?source=test HTTP/1.1\r\nX-Padding: {padding}\r\nContent-Length: 2\r\n\r\n{{}}"
        );

        let mut buffer = Vec::new();
        let request = read_http_request(&mut Cursor::new(wire), &mut buffer)
            .unwrap()
            .unwrap();

        assert_eq!(&buffer[request.body_range.clone()], b"{}");
        assert_eq!(request.route, OuterRoute::Handshake);
    }

    #[test]
    fn request_parser_keeps_pipelined_bytes_for_the_next_request() {
        let wire = b"POST /v1/a HTTP/1.1\r\nContent-Length: 3\r\n\r\nabcGET /v1/b HTTP/1.1\r\nConnection: close\r\n\r\n";
        let mut stream = Cursor::new(wire);
        let mut buffer = Vec::new();

        let first = read_http_request(&mut stream, &mut buffer)
            .unwrap()
            .unwrap();
        assert_eq!(first.path_str(&buffer).as_ref(), "/v1/a");
        assert_eq!(&buffer[first.body_range.clone()], &b"abc"[..]);
        assert!(first.keep_alive);
        buffer.drain(..first.request_length);

        let second = read_http_request(&mut stream, &mut buffer)
            .unwrap()
            .unwrap();
        assert_eq!(second.path_str(&buffer).as_ref(), "/v1/b");
        assert!(!second.keep_alive);
        buffer.drain(..second.request_length);
        // A clean EOF between requests is not a parse error.
        assert!(
            read_http_request(&mut stream, &mut buffer)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn request_parser_rejects_conflicting_message_framing() {
        let wire =
            b"POST /v1/handshake HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}";

        let error = read_http_request(&mut Cursor::new(wire), &mut Vec::new())
            .err()
            .unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn request_parser_applies_the_limit_to_headers_and_body_together() {
        let wire = format!(
            "POST /v1/handshake HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_REQUEST_BYTES
        );

        let error = read_http_request(&mut Cursor::new(wire), &mut Vec::new())
            .err()
            .unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn thumbnail_types_come_from_their_magic_bytes() {
        assert_eq!(
            ContentType::sniff_image(b"\x89PNG\r\n\x1a\n...."),
            ContentType::Png
        );
        assert_eq!(
            ContentType::sniff_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            ContentType::Jpeg
        );
        assert_eq!(
            ContentType::sniff_image(b"RIFF\0\0\0\0WEBPVP8 "),
            ContentType::Webp
        );
        assert_eq!(
            ContentType::sniff_image(b"RIFF\0\0\0\0WAVE"),
            ContentType::OctetStream
        );
        assert_eq!(ContentType::sniff_image(b""), ContentType::OctetStream);
    }

    #[test]
    fn connection_registry_caps_and_releases_slots() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let connections = Arc::new(Connections::default());
        for id in 0..MAX_CONCURRENT_CONNECTIONS as u64 - 1 {
            connections
                .open()
                .insert(u64::MAX - id, stream.try_clone().unwrap());
        }
        let guard = connections.try_register(&stream).unwrap();

        assert!(connections.try_register(&stream).is_none());
        drop(guard);

        assert_eq!(connections.open().len(), MAX_CONCURRENT_CONNECTIONS - 1);
    }

    #[test]
    fn policy_is_default_read_only_and_has_a_write_hook() {
        let policy = AccessPolicy::default();
        assert!(policy.permits_item("item", RemotePermission::Read));
        assert!(!policy.permits_item("item", RemotePermission::Write));
    }

    #[test]
    fn write_default_is_unrestricted_for_read_metadata() {
        let policy = AccessPolicy::from_config(&MountConfig {
            default_access: Some("write".to_string()),
            ..MountConfig::default()
        })
        .unwrap();
        assert!(policy.is_unrestricted());
    }

    #[test]
    fn starts_on_an_ephemeral_port_and_stops() {
        let dir = tempdir().unwrap();
        let (server, _) = serve_vault(
            &dir,
            "server.naivl",
            &[],
            MountConfig {
                password: Some("gate".to_string()),
                ..MountConfig::default()
            },
        );
        let info = server.info();
        assert!(info.running);
        assert!(info.port.unwrap() > 0);
        assert_eq!(info.mount_id.as_deref(), Some(server.id()));
        assert!(info.auth_required);
        assert!(!info.lan_enabled);
        assert!(info.network_addresses.is_empty());
        server.stop();
    }

    #[test]
    fn a_preferred_port_is_used_when_free_and_replaced_when_taken() {
        let free = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = free.local_addr().unwrap().port();
        drop(free);
        let hub = Hub::start(HubConfig {
            port: Some(port),
            ..HubConfig::default()
        })
        .unwrap();
        assert_eq!(hub.port(), port);

        // Another hub cannot have it, so it gets one of its own.
        let other = Hub::start(HubConfig {
            port: Some(port),
            ..HubConfig::default()
        })
        .unwrap();
        assert_ne!(other.port(), port);
        assert_ne!(other.port(), 0);
    }

    #[test]
    fn dropping_the_hub_releases_its_port_immediately() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-ports.naivl",
            &[],
            MountConfig {
                // LAN on so the listener holds the wildcard address and the
                // discovery responder thread holds real sockets too.
                lan_enabled: true,
                ..MountConfig::default()
            },
        );

        // While the hub lives, its port cannot be rebound. Probe with the
        // same wildcard address the hub used: macOS lets a specific IP
        // coexist with a wildcard listener under SO_REUSEADDR, but never two
        // wildcards.
        assert!(
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, port.port)).is_err(),
            "the running hub must own its port"
        );

        // Drop WITHOUT calling stop(): exactly the leak path this test pins.
        drop(server);

        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, port.port))
            .expect("the port must be rebindable right after drop");
        drop(listener);
    }

    #[test]
    fn the_hub_runs_while_any_mount_or_handle_is_alive() {
        let dir = tempdir().unwrap();
        let hub = Hub::start(HubConfig::default()).unwrap();
        let weak = hub.downgrade();
        let port = hub.port();
        let mount = hub
            .mount(
                open_vault(&dir, "server-weak.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        drop(hub);
        // The mount keeps it serving.
        let target = Target {
            port,
            vault: Box::leak(mount.id().to_string().into_boxed_str()),
        };
        assert_eq!(Client::auth(target).get("/v1/categories").status, 200);
        assert!(weak.upgrade().is_some());

        drop(mount);
        assert!(weak.upgrade().is_none(), "the last mount stops the hub");
        TcpListener::bind((Ipv4Addr::LOCALHOST, port)).expect("and frees its port");
    }

    #[test]
    fn info_lists_each_vault_with_its_labels_without_authentication() {
        let dir = tempdir().unwrap();
        let hub = Hub::start(HubConfig::default()).unwrap();
        let archive = hub
            .mount(
                open_vault(&dir, "server-info.naivl", &[]),
                MountConfig {
                    password: Some("gate".to_string()),
                    vault_file_name: Some("archive.naivl".to_string()),
                    ..MountConfig::default()
                },
            )
            .unwrap();
        // Without a file name the field is omitted, not null.
        let unnamed = hub
            .mount(
                open_vault(&dir, "server-info-2.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        let target = target_of(&hub, &archive);

        let reply = request(target, &http("GET", "/v1/info", None, b""));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.headers["content-type"], CBOR);
        let info = reply.value();
        assert_eq!(info["protocolVersion"], 5);
        assert_eq!(info["computerName"], computer_name());
        assert_eq!(info["instanceId"].as_str().unwrap().len(), 22);
        let vaults = info["vaults"].as_array().unwrap();
        assert_eq!(vaults.len(), 2);
        let named = vaults
            .iter()
            .find(|vault| vault["id"] == archive.id())
            .unwrap();
        assert_eq!(named["fileName"], "archive.naivl");
        assert_eq!(named["authRequired"], true);
        assert_eq!(named["authMode"], "password");
        assert_eq!(named["mode"], "read");
        assert_eq!(
            named["vaultId"],
            with_store_result(&archive, |store| store.vault_id())
        );
        let other = vaults
            .iter()
            .find(|vault| vault["id"] == unnamed.id())
            .unwrap();
        assert!(other.get("fileName").is_none());
        assert_eq!(other["authMode"], "open");
        assert_ne!(archive.id(), unnamed.id());
    }

    #[test]
    fn vaults_share_one_port_with_their_own_logins_and_sessions() {
        let dir = tempdir().unwrap();
        let hub = Hub::start(HubConfig::default()).unwrap();
        let locked = hub
            .mount(
                open_vault(&dir, "server-a.naivl", &[("a-pic", "{}", 1)]),
                MountConfig {
                    password: Some("gate".to_string()),
                    ..MountConfig::default()
                },
            )
            .unwrap();
        let open = hub
            .mount(
                open_vault(&dir, "server-b.naivl", &[("b-pic", "{}", 1)]),
                MountConfig::default(),
            )
            .unwrap();
        let (a, b) = (target_of(&hub, &locked), target_of(&hub, &open));
        assert_eq!(a.port, b.port);

        let on_a = login(a, "password", b"gate", None).client();
        let on_b = Client::auth(b);
        assert_eq!(on_a.get("/v1/items").value()["items"][0][0], "a-pic");
        assert_eq!(on_b.get("/v1/items").value()["items"][0][0], "b-pic");
        // Each vault keeps its own login: B is open, A still wants the password.
        assert!(matches!(
            login(a, "open", b"", None),
            Login::Refused(reply) if reply.status == 409
        ));
        // A session belongs to its vault; aimed at the other one it is unknown.
        let crossed = Client {
            target: b,
            ..on_a.clone()
        };
        assert_eq!(crossed.get("/v1/items").status, 401);

        // A vault the hub does not serve is not found, at login or in an envelope.
        let nowhere = Target {
            port: a.port,
            vault: "no-such-vault",
        };
        assert!(matches!(
            login(nowhere, "open", b"", None),
            Login::Refused(reply) if reply.status == 404 && reply.value()["error"] == "vault_not_found"
        ));
        let lost = Client {
            target: nowhere,
            ..on_b.clone()
        };
        let reply = lost.get("/v1/items");
        assert_eq!(reply.status, 404);
        assert_eq!(reply.value()["error"], "vault_not_found");
    }

    #[test]
    fn unmounting_a_vault_leaves_the_others_and_wakes_its_watchers() {
        let dir = tempdir().unwrap();
        let hub = Hub::start(HubConfig::default()).unwrap();
        let first = hub
            .mount(
                open_vault(&dir, "server-gone.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        let second = hub
            .mount(
                open_vault(&dir, "server-stays.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        let leaving = Client::auth(target_of(&hub, &first));
        let staying = Client::auth(target_of(&hub, &second));
        let baseline = leaving.get("/v1/changes").value()["cursor"]
            .as_u64()
            .unwrap();
        let watcher = {
            let leaving = leaving.clone();
            thread::spawn(move || {
                let started = Instant::now();
                leaving.get(&format!("/v1/changes?since={baseline}&timeoutMs=20000"));
                started.elapsed()
            })
        };
        thread::sleep(Duration::from_millis(150));
        drop(first);
        assert!(
            watcher.join().unwrap() < Duration::from_secs(5),
            "an unmount must answer parked long polls"
        );
        let reply = leaving.get("/v1/categories");
        assert_eq!(reply.status, 404);
        assert_eq!(reply.value()["error"], "vault_not_found");
        assert_eq!(staying.get("/v1/categories").status, 200);
        let info = request(
            target_of(&hub, &second),
            &http("GET", "/v1/info", None, b""),
        )
        .value();
        assert_eq!(info["vaults"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn only_vaults_shared_on_the_lan_are_visible_beyond_loopback() {
        let dir = tempdir().unwrap();
        let hub = Hub::start(HubConfig::default()).unwrap();
        let shared = hub
            .mount(
                open_vault(&dir, "server-lan.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        let private = hub
            .mount(
                open_vault(&dir, "server-private.naivl", &[]),
                MountConfig::default(),
            )
            .unwrap();
        let listening_on_lan = || lock(&hub.0.control).listener.as_ref().unwrap().lan;
        let lan_peer = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 77));
        let visible_from_lan = || -> Vec<String> {
            let info: serde_json::Value =
                serde_cbor::from_slice(&info_route(&hub.0.shared, lan_peer).unwrap()).unwrap();
            info["vaults"]
                .as_array()
                .unwrap()
                .iter()
                .map(|vault| vault["id"].as_str().unwrap().to_string())
                .collect()
        };

        // Nothing shared: loopback only, nothing announced, nothing visible.
        assert!(!listening_on_lan());
        assert!(lock(&hub.0.control).discovery.is_none());
        assert!(visible_from_lan().is_empty());
        assert!(hub.0.shared.mount_for(shared.id(), lan_peer).is_none());
        assert!(
            hub.0
                .shared
                .mount_for(shared.id(), IpAddr::V4(Ipv4Addr::LOCALHOST))
                .is_some()
        );

        shared.set_lan_enabled(true).unwrap();
        assert!(listening_on_lan());
        assert!(shared.info().discoverable_as.is_some());
        assert!(private.info().discoverable_as.is_none());
        assert!(private.info().network_addresses.is_empty());
        assert_eq!(visible_from_lan(), vec![shared.id().to_string()]);
        assert!(hub.0.shared.mount_for(private.id(), lan_peer).is_none());

        // A login from the LAN for the private vault finds nothing; for the
        // shared one it gets as far as the handshake.
        let handshake = |vault: &str| {
            let body = cbor(&json!({ "vault": vault, "mode": "open", "msg": [] }));
            login_route(&hub.0.shared, true, &body, lan_peer, "192.168.1.77:5000").1
        };
        let refused = handshake(private.id());
        assert_eq!(refused.0, 404);
        assert_eq!(
            serde_cbor::from_slice::<serde_json::Value>(&refused.1).unwrap()["error"],
            "vault_not_found"
        );
        // An empty SPAKE2 message is malformed, which proves it reached the vault.
        assert_eq!(handshake(shared.id()).0, 400);

        // Taking it back ends its client sessions and the LAN listener.
        let client = Client::auth(target_of(&hub, &shared));
        let owner = Client::owner(&shared, target_of(&hub, &shared));
        shared.set_lan_enabled(false).unwrap();
        assert_eq!(client.get("/v1/categories").status, 401);
        assert_eq!(owner.get("/v1/categories").status, 200, "the owner stays");
        assert!(!listening_on_lan());
        assert!(lock(&hub.0.control).discovery.is_none());
        assert!(visible_from_lan().is_empty());

        // A shared vault going away takes the LAN listener with it.
        shared.set_lan_enabled(true).unwrap();
        drop(shared);
        assert!(!listening_on_lan());
        drop(private);
    }

    #[test]
    fn data_routes_answer_only_inside_an_envelope() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(&dir, "server-plain.naivl", &[], MountConfig::default());
        for (method, path) in [
            ("GET", "/v1/categories"),
            ("GET", "/v1/items"),
            ("GET", "/v1/changes"),
            ("POST", "/v1/auth"),
            ("GET", "/v1/x"),
        ] {
            let reply = request(port, &http(method, path, None, b""));
            assert_eq!(reply.status, 404, "{method} {path}");
            assert_eq!(reply.value()["error"], "not_found");
        }
        let client = Client::auth(port);
        let categories = client.get("/v1/categories");
        assert_eq!(categories.status, 200);
        assert_eq!(categories.value(), json!([]));
        assert_eq!(client.get("/v1/nowhere").status, 404);
        // The inner request of an envelope cannot reach the login routes.
        assert_eq!(client.get("/v1/info").status, 404);
        server.stop();
    }

    #[test]
    fn password_logins_never_send_the_password_and_fail_at_confirmation() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-password.naivl",
            &[],
            MountConfig {
                password: Some("gate".to_string()),
                ..MountConfig::default()
            },
        );
        assert!(matches!(
            login(port, "password", b"wrong", None),
            Login::WrongSecret
        ));
        let client = login(port, "password", b"gate", None).client();
        assert_eq!(client.get("/v1/categories").status, 200);
        // A password vault refuses the other modes and says which one it uses.
        let Login::Refused(reply) = login(port, "open", b"", None) else {
            panic!("open login must be refused");
        };
        assert_eq!(reply.status, 409);
        assert_eq!(reply.value()["authMode"], "password");
        server.stop();
    }

    #[test]
    fn failed_handshakes_back_off_with_retry_after_and_success_resets() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-backoff.naivl",
            &[],
            MountConfig {
                password: Some("gate".to_string()),
                ..MountConfig::default()
            },
        );
        // A good login resets the counter, so it never starts the backoff.
        for _ in 0..8 {
            login(port, "password", b"gate", None).client();
        }
        for _ in 0..5 {
            assert!(matches!(
                login(port, "password", b"wrong", None),
                Login::WrongSecret
            ));
        }
        let Login::Refused(reply) = login(port, "password", b"gate", None) else {
            panic!("the sixth attempt must wait");
        };
        assert_eq!(reply.status, 429);
        assert_eq!(reply.value()["error"], "rate_limited");
        assert_eq!(reply.headers["retry-after"], "1");
        thread::sleep(Duration::from_millis(1_100));
        login(port, "password", b"gate", None).client();
        server.stop();
    }

    #[test]
    fn pairing_issues_a_device_key_that_logs_in_until_the_device_is_removed() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-pairing.naivl",
            &[],
            MountConfig {
                pairing_required: Some(true),
                ..MountConfig::default()
            },
        );
        assert_eq!(server.info().auth_mode, AuthMode::Pairing);
        let info = request(port, &http("GET", "/v1/info", None, b"")).value();
        assert_eq!(info["vaults"][0]["authMode"], "pairing");
        assert!(matches!(
            login(port, "open", b"", None),
            Login::Refused(reply) if reply.status == 409
        ));
        let status = server.pairing_status();
        assert!(status.required && status.available);
        let code = status.code.unwrap();
        let wrong = if code == "000000" { "000001" } else { "000000" };
        assert!(matches!(
            login(port, "pairing", wrong.as_bytes(), None),
            Login::WrongSecret
        ));

        let paired = login(port, "pairing", code.as_bytes(), None).client();
        assert_eq!(paired.get("/v1/categories").status, 200);
        let (device_id, device_key) = paired.device.clone().unwrap();
        let devices = server.paired_devices().unwrap();
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0].id, device_id);
        assert_eq!(devices[0].name, "Test laptop");
        // Single use: the next device needs the next code.
        assert_ne!(server.pairing_status().code.unwrap(), code);
        assert!(matches!(
            login(port, "pairing", code.as_bytes(), None),
            Login::WrongSecret
        ));

        let device = login(port, "device", &device_key, Some(&device_id)).client();
        assert_eq!(device.get("/v1/categories").status, 200);
        assert!(server.paired_devices().unwrap()[0].last_seen.is_some());
        // An unknown device fails exactly like a wrong key.
        assert!(matches!(
            login(port, "device", &device_key, Some("unknown-device")),
            Login::WrongSecret
        ));

        // Removal also cancels a handshake the device has in flight.
        let pending = start_login(port, "device", &device_key, Some(&device_id), false);
        assert!(server.remove_paired_device(&device_id).unwrap());
        let confirm = pending.confirm_body(None);
        let reply = request(port, &http("POST", "/v1/handshake/confirm", None, &confirm));
        assert_eq!(reply.status, 401);
        assert_eq!(device.get("/v1/categories").status, 401);
        assert_eq!(paired.get("/v1/categories").status, 401);
        assert!(matches!(
            login(port, "device", &device_key, Some(&device_id)),
            Login::WrongSecret
        ));
        server.stop();
    }

    #[test]
    fn turning_pairing_on_ends_open_sessions_and_persists_in_the_vault() {
        let dir = tempdir().unwrap();
        let (server, port) =
            serve_vault(&dir, "server-pairing-on.naivl", &[], MountConfig::default());
        let open = Client::auth(port);
        let owner = Client::owner(&server, port);
        assert!(server.pairing_status().code.is_none());

        server.set_pairing_required(true).unwrap();
        assert_eq!(open.get("/v1/categories").status, 401);
        assert_eq!(owner.get("/v1/categories").status, 200, "the owner stays");
        assert!(with_store_result(&server, |store| store
            .pairing_required()
            .unwrap()));
        assert!(server.pairing_status().code.is_some());

        server.set_pairing_required(false).unwrap();
        Client::auth(port);
        server.stop();

        // A password vault has no pairing switch.
        let (server, _) = serve_vault(
            &dir,
            "server-pairing-password.naivl",
            &[],
            MountConfig {
                password: Some("gate".to_string()),
                ..MountConfig::default()
            },
        );
        assert!(!server.pairing_status().available);
        assert!(server.set_pairing_required(true).is_err());
        server.stop();
    }

    #[test]
    fn envelopes_reject_tampering_replays_and_unknown_sessions() {
        let dir = tempdir().unwrap();
        let (server, port) =
            serve_vault(&dir, "server-envelope.naivl", &[], MountConfig::default());
        let client = Client::auth(port);

        let (counter, wire) = client.envelope("GET", "/v1/categories", None);
        let reply = client.open(counter, request(port, &wire));
        assert_eq!(reply.status, 200);
        // The same envelope again is a replay.
        let replayed = request(port, &wire);
        assert_eq!(replayed.status, 401);
        assert_eq!(replayed.value()["error"], "session");

        let (_, mut tampered) = client.envelope("GET", "/v1/categories", None);
        let last = tampered.len() - 1;
        tampered[last] ^= 1;
        assert_eq!(request(port, &tampered).status, 401);

        // Out of order inside the window is fine, once each.
        let later = client.envelope("GET", "/v1/changes", None);
        let earlier = client.envelope("GET", "/v1/changes", None);
        let earliest = client.envelope("GET", "/v1/changes", None);
        for (counter, wire) in [&earliest, &later, &earlier] {
            assert_eq!(client.open(*counter, request(port, wire)).status, 200);
        }
        assert_eq!(request(port, &earlier.1).status, 401);

        // A counter a whole window behind the newest is refused.
        client
            .counter
            .fetch_add(crate::transport::REPLAY_WINDOW + 10, Ordering::Relaxed);
        assert_eq!(client.get("/v1/changes").status, 200);
        client.counter.store(earliest.0 + 5, Ordering::Relaxed);
        assert_eq!(client.get("/v1/changes").status, 401);

        let forged = Client {
            session_id: "no-such-session".to_string(),
            ..client.clone()
        };
        assert_eq!(forged.get("/v1/categories").status, 401);
        server.stop();
    }

    #[test]
    fn confirm_from_another_address_does_not_cancel_the_handshake() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(&dir, "server-confirm.naivl", &[], MountConfig::default());
        let start = start_login(port, "open", b"", None, false);
        let confirm = start.confirm_body(None);
        let elsewhere = auth::confirm_route(
            &server.state,
            &confirm,
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 9)),
            "10.0.0.9:1",
        );
        assert_eq!(elsewhere.0, 401);
        let client = start.finish();
        assert_eq!(client.get("/v1/categories").status, 200);
        server.stop();
    }

    #[test]
    fn item_acl_hides_unreadable_items_and_images() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-acl.naivl",
            &[("hidden", r#"{"prompt":"hidden"}"#, 1)],
            MountConfig {
                default_access: Some("none".to_string()),
                ..MountConfig::default()
            },
        );
        let client = Client::auth(port);
        let items = client.get("/v1/items?limit=10");
        assert_eq!(items.status, 200);
        assert_eq!(items.value()["items"], json!([]));
        assert_eq!(items.value()["total"], 0);
        for path in ["categories", "tags", "tags/images?type=generic&text=hidden"] {
            let response = client.get(&format!("/v1/{path}"));
            assert_eq!(response.status, 200);
            assert_eq!(
                response.value(),
                json!([]),
                "{path} must not leak hidden item data"
            );
        }
        for route in ["full", "thumbnail", "metadata", "captions"] {
            assert_eq!(
                client.get(&format!("/v1/images/hidden/{route}")).status,
                404
            );
        }
        server.stop();
    }

    #[test]
    fn remote_insert_roundtrip_works_when_the_policy_grants_writes() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-write.naivl",
            &[],
            MountConfig {
                default_access: Some("write".to_string()),
                ..MountConfig::default()
            },
        );
        let client = Client::auth(port);

        // Exactly what RemoteVaultBackend sends: a CBOR map whose payloads
        // are byte strings, not base64 text.
        let response = client.send(
            "POST",
            "/v1/images",
            &insert_body(Some("bulk-1"), r#"{"prompt":"test"}"#, b"image-bytes"),
        );
        assert_eq!(
            response.status, 200,
            "insert must succeed under write policy"
        );
        assert_eq!(response.value(), json!({ "imageId": "bulk-1" }));

        // The inserted image must be readable back through the item routes.
        let full = client.get("/v1/images/bulk-1/full");
        assert_eq!(full.status, 200);
        assert_eq!(full.headers["content-type"], "image/png");
        assert_eq!(&full.body, b"image-bytes");
        // Thumbnails are raw bytes typed by their magic bytes, not CBOR.
        let thumbnail = client.get("/v1/images/bulk-1/thumbnail");
        assert_eq!(thumbnail.status, 200);
        assert_eq!(
            thumbnail.headers["content-type"],
            "application/octet-stream"
        );
        assert_eq!(&thumbnail.body, b"thumb");
        assert_eq!(client.get("/v1/images/missing/thumbnail").status, 404);
        let metadata = client.get("/v1/images/bulk-1/metadata");
        assert_eq!(metadata.status, 200);
        assert_eq!(metadata.headers["content-type"], CBOR);
        assert_eq!(metadata.value(), json!(r#"{"prompt":"test"}"#));
        assert_eq!(client.get("/v1/images/missing/metadata").status, 404);

        // Category assignment takes a CBOR body on the slash-free path.
        let category = client.send("POST", "/v1/categories", &json!({ "title": "picked" }));
        let category_id = category.value()["categoryId"].as_str().unwrap().to_string();
        let assigned = client.send(
            "POST",
            "/v1/images/bulk-1/categories",
            &json!({ "categoryId": category_id }),
        );
        assert_eq!(assigned.status, 200);
        assert_eq!(assigned.value(), json!({ "assigned": true }));
        let categories = client.get("/v1/categories").value();
        assert_eq!(categories[0]["image_count"], 1);

        let deleted = client.send("DELETE", "/v1/images/bulk-1", &json!(null));
        assert_eq!(deleted.value(), json!({ "deleted": true }));
        assert_eq!(client.get("/v1/items").value()["total"], 0);
        server.stop();
    }

    #[test]
    fn items_are_filtered_and_paged_in_the_store() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-filter.naivl",
            &[("old", "{}", 1), ("categorized", "{}", 2), ("new", "{}", 3)],
            MountConfig::default(),
        );
        with_server_store(&server, |store| {
            let category = store.add_category("selected").unwrap();
            store
                .assign_image_to_category("categorized", &category)
                .unwrap();
        });
        let client = Client::auth(port);

        let page = client.get("/v1/items?categoryMode=categorized&sort=oldest&limit=1");

        assert_eq!(page.status, 200);
        assert_eq!(page.value()["total"], 1);
        assert_eq!(page.value()["items"][0][0], "categorized");
        server.stop();
    }

    #[test]
    fn items_apply_a_restrictive_policy_and_caption_filters() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-filter-acl.naivl",
            &[
                ("visible", r#"{"prompt":"alpha"}"#, 1),
                ("hidden", r#"{"prompt":"alpha"}"#, 2),
                ("other", r#"{"prompt":"beta"}"#, 3),
            ],
            MountConfig {
                item_rules: vec![ServerAccessRule {
                    image_id: "hidden".to_string(),
                    access: "none".to_string(),
                }],
                ..MountConfig::default()
            },
        );
        let client = Client::auth(port);

        // Restricted policies still answer, with hidden rows dropped and the
        // counters collapsed to what is visible.
        let page = client.get("/v1/items?limit=1").value();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0][0], "other");
        assert_eq!(page["next_offset"], json!(null));

        let page = client
            .get("/v1/items?captionType=generic&captionText=alpha")
            .value();
        let ids: Vec<&str> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item[0].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["visible"]);

        // A caption type without text (or the reverse) is malformed.
        assert_eq!(client.get("/v1/items?captionType=generic").status, 400);
        assert_eq!(client.get("/v1/items?captionText=alpha").status, 400);
        server.stop();
    }

    #[test]
    fn items_carry_summary_fields_and_each_category_title_once_per_page() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-items.naivl",
            &[
                ("a", r#"{"prompt":"blue sky, cat"}"#, 1),
                ("b", r#"{"prompt":"cat"}"#, 2),
                ("hidden", r#"{"prompt":"secret"}"#, 3),
            ],
            MountConfig {
                item_rules: vec![ServerAccessRule {
                    image_id: "hidden".to_string(),
                    access: "none".to_string(),
                }],
                ..MountConfig::default()
            },
        );
        let (shared, private) = with_store_result(&server, |store| {
            let shared = store.add_category("shared").unwrap();
            let private = store.add_category("private").unwrap();
            for image in ["a", "b"] {
                store.assign_image_to_category(image, &shared).unwrap();
            }
            store.assign_image_to_category("hidden", &private).unwrap();
            (shared, private)
        });
        let owner = Client::owner(&server, port);

        let page = owner.get("/v1/items").value();
        assert_eq!(page["total"], 3);
        let categories = page["categories"].as_array().unwrap();
        // Captions sort type first, then newest first: "cat" came after
        // "blue sky" in the prompt, so it is the primary caption.
        let row_a = &page["items"][2];
        assert_eq!(row_a[0], "a");
        assert_eq!(row_a[1], 1);
        assert_eq!(row_a[2], "cat");
        assert_eq!(row_a[3], "cat\nblue sky\nshared");
        let row_a_cats: Vec<(&str, &str)> = row_a[4]
            .as_array()
            .unwrap()
            .iter()
            .map(|idx| {
                let pair = &categories[idx.as_u64().unwrap() as usize];
                (pair[0].as_str().unwrap(), pair[1].as_str().unwrap())
            })
            .collect();
        assert_eq!(row_a_cats, [(shared.as_str(), "shared")]);
        assert_eq!(
            owner.get("/v1/images/a/captions").value(),
            json!([["generic", ["cat", "blue sky"]]])
        );
        assert_eq!(owner.get("/v1/images/missing/captions").value(), json!([]));
        let cat_map: HashMap<&str, &str> = categories
            .iter()
            .map(|pair| (pair[0].as_str().unwrap(), pair[1].as_str().unwrap()))
            .collect();
        assert_eq!(
            cat_map,
            HashMap::from([(shared.as_str(), "shared"), (private.as_str(), "private")])
        );

        // `ids` answers in the order asked and skips unknown ids.
        let page = owner.get("/v1/items?ids=b,missing,a").value();
        let ids: Vec<&str> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item[0].as_str().unwrap())
            .collect();
        assert_eq!(ids, ["b", "a"]);

        // A LAN client never sees a hidden row's category title either.
        let page = Client::auth(port).get("/v1/items").value();
        assert_eq!(page["total"], 2);
        assert_eq!(page["categories"], json!([[shared.as_str(), "shared"]]));
        server.stop();
    }

    /// `search` must match exactly what clients matched before it moved to
    /// the server: `searchText.includes(query.trim().toLowerCase())`, where
    /// `searchText` is the lowercase captions and category titles, one per
    /// line. This rebuilds that blob from the per-image captions route and
    /// compares it with the server's answer, unicode lowercasing included.
    #[test]
    fn search_matches_the_old_client_search_text_semantics() {
        let dir = tempdir().unwrap();
        let images = [
            ("rich", r#"{"prompt":"Blue Sky, ÉCOLE, ΟΔΟΣ"}"#, 3),
            ("cat", r#"{"prompt":"black cat"}"#, 2),
            ("bare", "{}", 1),
        ];
        let (server, port) =
            serve_vault(&dir, "server-search.naivl", &images, MountConfig::default());
        with_server_store(&server, |store| {
            let category = store.add_category("Ünïcode Cat").unwrap();
            store.assign_image_to_category("bare", &category).unwrap();
        });
        let client = Client::auth(port);
        let page = client.get("/v1/items").value();
        let page_cats = page["categories"].as_array().unwrap();
        let search_text = |row: &serde_json::Value| {
            let id = row[0].as_str().unwrap();
            let runs = client.get(&format!("/v1/images/{id}/captions")).value();
            let captions = runs.as_array().unwrap().iter().flat_map(|run| {
                run[1]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|text| text.as_str().unwrap().to_lowercase())
            });
            let categories = row[4].as_array().unwrap().iter().map(|idx| {
                page_cats[idx.as_u64().unwrap() as usize][1]
                    .as_str()
                    .unwrap()
                    .to_lowercase()
            });
            captions.chain(categories).collect::<Vec<_>>().join("\n")
        };
        let rows = page["items"].as_array().unwrap();
        for row in rows {
            assert_eq!(row[3].as_str().unwrap(), search_text(row));
        }

        for query in [
            "CAT", " cat ", "école", "ÉCOLE", "οδος", "ΟΔΟΣ", "ünï", "sky", "zebra", "e, b",
        ] {
            let expected: Vec<&str> = rows
                .iter()
                .filter(|row| search_text(row).contains(&query.trim().to_lowercase()))
                .map(|row| row[0].as_str().unwrap())
                .collect();
            let encoded: String = query.bytes().map(|byte| format!("%{byte:02X}")).collect();
            let found = client.get(&format!("/v1/items?search={encoded}")).value();
            let ids: Vec<&str> = found["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row[0].as_str().unwrap())
                .collect();
            assert_eq!(ids, expected, "search {query:?}");
            assert_eq!(found["total"], expected.len(), "search {query:?}");
        }
        // Final sigma lowercases to ς in both JavaScript and Rust.
        assert_eq!(
            client
                .get("/v1/items?search=%CE%BF%CE%B4%CE%BF%CF%82")
                .value()["total"],
            1
        );
        server.stop();
    }

    #[test]
    fn search_and_caption_sorts_page_on_the_server() {
        let dir = tempdir().unwrap();
        let images = [
            ("b-new", r#"{"prompt":"beta"}"#, 4),
            ("a", r#"{"prompt":"Alpha"}"#, 3),
            ("b-old", r#"{"prompt":"beta"}"#, 2),
            ("none", "{}", 1),
        ];
        let (server, port) =
            serve_vault(&dir, "server-sort.naivl", &images, MountConfig::default());
        let client = Client::auth(port);
        let ids = |path: &str| -> (Vec<String>, serde_json::Value) {
            let page = client.get(path).value();
            let ids = page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|row| row[0].as_str().unwrap().to_string())
                .collect();
            (ids, page)
        };

        // Ties keep the newest-first order; a missing caption sorts first.
        assert_eq!(
            ids("/v1/items?sort=caption_asc").0,
            ["none", "a", "b-new", "b-old"]
        );
        assert_eq!(
            ids("/v1/items?sort=caption_desc").0,
            ["b-new", "b-old", "a", "none"]
        );
        let (page_ids, page) = ids("/v1/items?sort=caption_asc&limit=2&offset=1");
        assert_eq!(page_ids, ["a", "b-new"]);
        assert_eq!(page["total"], 4);
        assert_eq!(page["next_offset"], 3);
        let (page_ids, page) = ids("/v1/items?search=BETA&sort=oldest&limit=1");
        assert_eq!(page_ids, ["b-old"]);
        assert_eq!(
            (page["total"].clone(), page["next_offset"].clone()),
            (json!(2), json!(1))
        );
        // Search combines with the SQL filters.
        assert_eq!(ids("/v1/items?search=beta&minCreatedAt=3").0, ["b-new"]);
        assert_eq!(client.get("/v1/items?sort=sideways").status, 400);
        server.stop();
    }

    #[test]
    fn tags_list_counts_and_load_their_images_on_demand() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-tags.naivl",
            &[
                ("old", r#"{"prompt":"cat, sky"}"#, 1),
                ("hidden", r#"{"prompt":"cat"}"#, 2),
                ("new", r#"{"prompt":"cat"}"#, 3),
            ],
            MountConfig {
                item_rules: vec![ServerAccessRule {
                    image_id: "hidden".to_string(),
                    access: "none".to_string(),
                }],
                ..MountConfig::default()
            },
        );
        let owner = Client::owner(&server, port);
        let lan = Client::auth(port);
        let sorted = |value: serde_json::Value| {
            let mut rows = value.as_array().unwrap().clone();
            rows.sort_by_key(|row| row[0].as_str().unwrap().to_string());
            serde_json::Value::Array(rows)
        };

        // Compact (text, type, image count) tuples; no image ids.
        assert_eq!(
            sorted(owner.get("/v1/tags").value()),
            json!([["cat", "generic", 3], ["sky", "generic", 1]])
        );
        assert_eq!(
            owner.get("/v1/tags/images?type=generic&text=cat").value(),
            json!(["new", "hidden", "old"])
        );
        // A LAN client's counts and ids leave out what it may not read.
        assert_eq!(
            sorted(lan.get("/v1/tags").value()),
            json!([["cat", "generic", 2], ["sky", "generic", 1]])
        );
        assert_eq!(
            lan.get("/v1/tags/images?type=generic&text=cat").value(),
            json!(["new", "old"])
        );
        assert_eq!(
            owner.get("/v1/tags/images?type=chara&text=cat").value(),
            json!([])
        );
        assert_eq!(owner.get("/v1/tags/images?type=generic").status, 400);
        server.stop();
    }

    #[test]
    fn remote_insert_is_rejected_without_write_access() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-readonly.naivl",
            &[],
            MountConfig::default(), // defaults to read
        );
        let client = Client::auth(port);
        let response = client.send("POST", "/v1/images", &insert_body(None, "{}", b"i"));
        // Denials must be explicit so remote clients can show an actionable
        // message instead of a generic server failure.
        assert_eq!(response.status, 403);
        assert_eq!(response.value()["error"], "forbidden");
        server.stop();
    }

    #[test]
    fn update_access_tightens_a_running_server_without_restarting() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-hot-acl.naivl",
            &[("pic", r#"{"prompt":"x"}"#, 1)],
            MountConfig::default(), // default read access
        );
        let client = Client::auth(port);
        assert_eq!(client.get("/v1/images/pic/full").status, 200);

        // Tighten to no access; the SAME session must immediately lose
        // reach to items — no restart, so the port stays put too.
        server
            .update_access("none", &[])
            .expect("policy update must apply");
        assert_eq!(client.get("/v1/images/pic/full").status, 404);
        assert_eq!(client.get("/v1/categories").status, 200);

        server.stop();
    }

    #[test]
    fn changes_route_pushes_mutations_to_long_poll_watchers() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-changes.naivl",
            &[],
            MountConfig {
                default_access: Some("write".into()),
                ..MountConfig::default()
            },
        );
        let client = Client::auth(port);
        let cursor = |reply: Reply| {
            let value = reply.value();
            assert_eq!(
                value.as_object().unwrap().len(),
                1,
                "only the cursor: {value}"
            );
            value["cursor"].as_u64().unwrap()
        };

        // Baseline: no `since` answers immediately with the current cursor.
        let baseline = cursor(client.get("/v1/changes"));

        // A committed HTTP write wakes the parked poll long before its timeout.
        let watcher = {
            let client = client.clone();
            thread::spawn(move || {
                let started = Instant::now();
                let reply = client.get(&format!("/v1/changes?since={baseline}&timeoutMs=10000"));
                (started.elapsed(), reply)
            })
        };
        thread::sleep(Duration::from_millis(150));
        let category = client.send("POST", "/v1/categories", &json!({ "title": "wake" }));
        assert_eq!(category.status, 200);
        let (elapsed, reply) = watcher.join().unwrap();
        assert!(
            elapsed < Duration::from_secs(5),
            "poll woke late: {elapsed:?}"
        );
        assert!(cursor(reply) > baseline);

        // A failed HTTP mutation must not move the cursor.
        let current = cursor(client.get("/v1/changes"));
        let bad_insert = client.send(
            "POST",
            "/v1/images",
            &json!({
                "metadataCommentJson": "{}",
                "imageType": "image/png",
                "thumbnail": [1]
            }),
        );
        assert_eq!(bad_insert.status, 400);
        let unchanged = cursor(client.get(&format!("/v1/changes?since={current}&timeoutMs=200")));
        assert_eq!(unchanged, current);

        let insert = client.send("POST", "/v1/images", &insert_body(None, "{}", b"image"));
        assert_eq!(insert.status, 200);
        let after_insert =
            cursor(client.get(&format!("/v1/changes?since={current}&timeoutMs=200")));
        assert!(after_insert > current);

        server.stop();
    }

    #[test]
    fn owner_session_bypasses_a_restrictive_policy_and_is_handed_out_once() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-owner.naivl",
            &[("hidden", r#"{"prompt":"hidden"}"#, 1)],
            MountConfig {
                password: Some("gate".to_string()),
                default_access: Some("none".to_string()),
                ..MountConfig::default()
            },
        );
        // The host never runs the password handshake: it already unlocked
        // the vault, and the owner session alone authorizes it.
        let owner = Client::owner(&server, port);
        let page = owner.get("/v1/items").value();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0][0], "hidden");
        assert_eq!(owner.get("/v1/images/hidden/full").status, 200);
        assert_eq!(owner.get("/v1/images/hidden/metadata").status, 200);
        assert_eq!(
            owner.get("/v1/images/hidden/captions").value(),
            json!([["generic", ["hidden"]]])
        );
        let category = owner.send("POST", "/v1/categories", &json!({ "title": "mine" }));
        assert_eq!(category.status, 200, "the owner writes under any policy");
        assert_eq!(owner.get("/v1/categories").value()[0]["title"], "mine");
        let inserted = owner.send("POST", "/v1/images", &insert_body(Some("new"), "{}", b"i"));
        assert_eq!(inserted.status, 200);

        // Nobody else gets the owner session.
        assert!(server.take_owner_credentials().is_none());
        let lan = login(port, "password", b"gate", None).client();
        assert_ne!(lan.session_id, owner.session_id);
        assert_eq!(lan.get("/v1/items").value()["total"], 0);
        server.stop();
    }

    #[test]
    fn lan_clients_stay_bound_by_the_policy_while_the_owner_is_not() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-owner-lan.naivl",
            &[("visible", "{}", 1), ("hidden", "{}", 2)],
            MountConfig {
                item_rules: vec![ServerAccessRule {
                    image_id: "hidden".to_string(),
                    access: "none".to_string(),
                }],
                ..MountConfig::default() // read-only for everything else
            },
        );
        let lan = Client::auth(port);
        let owner = Client::owner(&server, port);

        let page = lan.get("/v1/items").value();
        assert_eq!(page["total"], 1);
        assert_eq!(page["items"][0][0], "visible");
        assert_eq!(lan.get("/v1/images/hidden/full").status, 404);
        assert_eq!(lan.get("/v1/categories").value(), json!([]));
        let denied = lan.send("POST", "/v1/categories", &json!({ "title": "nope" }));
        assert_eq!(denied.status, 403);
        assert_eq!(
            lan.send("DELETE", "/v1/images/visible", &json!(null))
                .status,
            403
        );
        // `/v1/info` keeps describing the LAN client's mode.
        let info = request(port, &http("GET", "/v1/info", None, b"")).value();
        assert_eq!(info["vaults"][0]["mode"], "read");

        assert_eq!(owner.get("/v1/items").value()["total"], 2);
        let deleted = owner.send("DELETE", "/v1/images/hidden", &json!(null));
        assert_eq!(deleted.value(), json!({ "deleted": true }));
        server.stop();
    }

    #[test]
    fn owner_writes_wake_lan_watchers() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(
            &dir,
            "server-owner-changes.naivl",
            &[],
            MountConfig::default(),
        );
        let lan = Client::auth(port);
        let owner = Client::owner(&server, port);
        let baseline = lan.get("/v1/changes").value()["cursor"].as_u64().unwrap();
        let watcher = thread::spawn(move || {
            lan.get(&format!("/v1/changes?since={baseline}&timeoutMs=10000"))
                .value()["cursor"]
                .as_u64()
                .unwrap()
        });
        thread::sleep(Duration::from_millis(150));
        let started = Instant::now();
        assert_eq!(
            owner
                .send("POST", "/v1/categories", &json!({ "title": "host" }))
                .status,
            200
        );
        assert!(watcher.join().unwrap() > baseline);
        assert!(started.elapsed() < Duration::from_secs(5));
        server.stop();
    }

    #[test]
    fn one_connection_serves_requests_until_the_client_asks_to_close() {
        let dir = tempdir().unwrap();
        let (server, port) =
            serve_vault(&dir, "server-keepalive.naivl", &[], MountConfig::default());
        let client = Client::auth(port);
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        for _ in 0..2 {
            let (counter, wire) = client.envelope("GET", "/v1/changes", None);
            stream.write_all(&wire).unwrap();
            let reply = read_reply(&mut stream);
            assert_eq!(reply.headers["connection"], "keep-alive");
            assert_eq!(client.open(counter, reply).status, 200);
        }

        let (counter, mut closing) = client.envelope("GET", "/v1/categories", None);
        let head_end = closing.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 2;
        closing.splice(head_end..head_end, *b"Connection: close\r\n");
        stream.write_all(&closing).unwrap();
        let reply = read_reply(&mut stream);
        assert_eq!(reply.headers["connection"], "close");
        let reply = client.open(counter, reply);
        assert_eq!(reply.status, 200);
        assert_eq!(stream.read(&mut [0_u8; 1]).unwrap(), 0, "server must close");
        server.stop();
    }

    #[test]
    fn dropping_the_server_closes_idle_kept_alive_connections() {
        let dir = tempdir().unwrap();
        let (server, port) = serve_vault(&dir, "server-idle.naivl", &[], MountConfig::default());
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port.port)).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .write_all(&http("GET", "/v1/info", None, b""))
            .unwrap();
        assert_eq!(read_reply(&mut stream).status, 200);

        let started = Instant::now();
        drop(server);

        // The idle socket closes right away instead of after IDLE_TIMEOUT.
        assert_eq!(stream.read(&mut [0_u8; 1]).unwrap_or(0), 0);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn zstd_applies_inside_the_envelope_only_when_the_session_negotiated_it() {
        let dir = tempdir().unwrap();
        let prompt = json!({ "prompt": "a long and repetitive prompt ".repeat(20) }).to_string();
        let images: Vec<(String, i64)> = (0..20)
            .map(|index| (format!("img-{index}"), index))
            .collect();
        let images: Vec<(&str, &str, i64)> = images
            .iter()
            .map(|(id, created_at)| (id.as_str(), prompt.as_str(), *created_at))
            .collect();
        let (server, port) =
            serve_vault(&dir, "server-zstd.naivl", &images, MountConfig::default());

        let plain = Client::auth(port).get("/v1/items");
        assert!(plain.body.len() >= ZSTD_MIN_BYTES);
        assert!(!plain.headers.contains_key("x-zstd"));

        let client = start_login(port, "open", b"", None, true).finish();
        let compressed = client.get("/v1/items");
        assert_eq!(compressed.headers["x-zstd"], "1");
        assert_eq!(compressed.headers["content-type"], CBOR);
        assert!(compressed.body.len() < plain.body.len());
        let decompressed = zstd::bulk::decompress(&compressed.body, 16 * 1024 * 1024).unwrap();
        assert_eq!(decompressed, plain.body);

        // Small bodies and images are never compressed.
        for path in [
            "/v1/changes",
            "/v1/images/img-0/full",
            "/v1/images/img-0/thumbnail",
        ] {
            let reply = client.get(path);
            assert_eq!(reply.status, 200);
            assert!(
                !reply.headers.contains_key("x-zstd"),
                "{path} must stay raw"
            );
        }
        server.stop();
    }

    #[test]
    fn binary_request_envelope_roundtrips_and_rejects_malformed() {
        let mut plain = Vec::new();
        plain.push(EnvelopeMethod::Post as u8);
        let path = "/v1/images?limit=10";
        plain.extend_from_slice(&(path.len() as u16).to_be_bytes());
        plain.extend_from_slice(path.as_bytes());
        plain.extend_from_slice(b"payload");
        let (method, decoded_path, body) = decode_sealed_request(&plain).unwrap();
        assert_eq!(method, EnvelopeMethod::Post);
        assert_eq!(decoded_path, path);
        assert_eq!(body, b"payload");
        assert!(decode_sealed_request(&[]).is_none());
        assert!(decode_sealed_request(&[9, 0, 0]).is_none());
        assert!(decode_sealed_request(&[0, 0, 5, b'a']).is_none());
    }

    #[test]
    fn concurrent_readers_serve_thumbnails_and_full_with_metadata_in_parallel() {
        let dir = tempdir().unwrap();
        // Build a minimal real 1x1 PNG without metadata so `?withMetadata=1` splices it.
        let one_px = {
            let mut plain = Vec::new();
            let img = naivault_vault::png::attach_metadata(
                &base64::Engine::decode(
                    &base64::engine::general_purpose::STANDARD,
                    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
                )
                .unwrap(),
                r#"{"prompt":"1girl"}"#,
            )
            .unwrap();
            plain.extend_from_slice(
                &naivault_vault::png::strip_metadata(&img, r#"{"prompt":"1girl"}"#).unwrap(),
            );
            plain
        };
        let mut vault = Vault::create(dir.path().join("par.nvlhd"), LockMode::Open, None).unwrap();
        for i in 0..8 {
            vault
                .insert_image(ImageInput {
                    id: Some(&format!("p-{i}")),
                    metadata_comment_json: r#"{"prompt":"1girl"}"#,
                    image_type: "image/png",
                    image_bytes: &one_px,
                    thumbnail_bytes: &one_px,
                    created_at: Some(i),
                })
                .unwrap();
        }
        let store = Arc::new(Mutex::new(Some(vault)));
        let hub = Hub::start(HubConfig::default()).unwrap();
        let mount = hub.mount(store.clone(), MountConfig::default()).unwrap();
        let target = target_of(&hub, &mount);
        let client = Client::auth(target);

        let handles: Vec<_> = (0..8)
            .map(|i| {
                let c = client.clone();
                let expected = one_px.clone();
                thread::spawn(move || {
                    let thumb = c.get(&format!("/v1/images/p-{i}/thumbnail"));
                    assert_eq!(thumb.status, 200);
                    assert_eq!(thumb.headers["content-type"], "image/png");
                    assert_eq!(thumb.body, expected);

                    let full = c.get(&format!("/v1/images/p-{i}/full?withMetadata=1"));
                    assert_eq!(full.status, 200);
                    assert_eq!(full.headers["content-type"], "image/png");
                    let parsed = naivault_vault::png::parse(&full.body).unwrap();
                    assert_eq!(
                        naivault_vault::png::novelai_metadata_json(&parsed).as_deref(),
                        Some(r#"{"prompt":"1girl"}"#)
                    );
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }
        drop(mount);
        // After unmounting, ReaderPool drained every VaultReader so close() succeeds cleanly.
        let vault = store.lock().unwrap().take().unwrap();
        vault.close().unwrap();
    }

    /// A hub serving one vault, as the tests drive it: the mount keeps its
    /// hub running. Derefs to the mount.
    struct TestServer(VaultMount);

    impl TestServer {
        fn stop(self) {}
    }

    impl Deref for TestServer {
        type Target = VaultMount;

        fn deref(&self) -> &VaultMount {
            &self.0
        }
    }

    /// Where a test client sends requests: the hub's port and the mount id.
    #[derive(Clone, Copy)]
    struct Target {
        port: u16,
        vault: &'static str,
    }

    fn target_of(hub: &Hub, mount: &VaultMount) -> Target {
        Target {
            port: hub.port(),
            // Tests are short-lived; leaking a 22-byte id keeps Target Copy.
            vault: Box::leak(mount.id().to_string().into_boxed_str()),
        }
    }

    /// Creates an open vault with the given `(id, metadata, created_at)`
    /// images.
    fn open_vault(
        dir: &tempfile::TempDir,
        file: &str,
        images: &[(&str, &str, i64)],
    ) -> Arc<Mutex<Option<Vault>>> {
        let mut store = Vault::create(dir.path().join(file), LockMode::Open, None).unwrap();
        for (id, metadata, created_at) in images {
            store
                .insert_image(ImageInput {
                    id: Some(id),
                    metadata_comment_json: metadata,
                    image_type: "image/png",
                    image_bytes: b"image",
                    thumbnail_bytes: b"thumb",
                    created_at: Some(*created_at),
                })
                .unwrap();
        }
        Arc::new(Mutex::new(Some(store)))
    }

    /// Creates an open vault and serves it alone on a new hub.
    fn serve_vault(
        dir: &tempfile::TempDir,
        file: &str,
        images: &[(&str, &str, i64)],
        config: MountConfig,
    ) -> (TestServer, Target) {
        let hub = Hub::start(HubConfig::default()).unwrap();
        let mount = hub.mount(open_vault(dir, file, images), config).unwrap();
        let target = target_of(&hub, &mount);
        (TestServer(mount), target)
    }

    fn with_server_store(server: &VaultMount, action: impl FnOnce(&mut Vault)) {
        with_store_result(server, action);
    }

    fn with_store_result<T>(server: &VaultMount, action: impl FnOnce(&mut Vault) -> T) -> T {
        action(server.state.store.lock().unwrap().as_mut().unwrap())
    }

    fn cbor(value: &impl Serialize) -> Vec<u8> {
        serde_cbor::to_vec(value).unwrap()
    }

    /// An insert body with real CBOR byte strings for both payloads.
    fn insert_body(id: Option<&str>, metadata: &str, image: &[u8]) -> serde_cbor::Value {
        use serde_cbor::Value;
        let mut fields = std::collections::BTreeMap::from([
            (
                Value::Text("metadataCommentJson".into()),
                Value::Text(metadata.into()),
            ),
            (
                Value::Text("imageType".into()),
                Value::Text("image/png".into()),
            ),
            (Value::Text("image".into()), Value::Bytes(image.to_vec())),
            (
                Value::Text("thumbnail".into()),
                Value::Bytes(b"thumb".to_vec()),
            ),
            (Value::Text("createdAt".into()), Value::Integer(42)),
        ]);
        if let Some(id) = id {
            fields.insert(Value::Text("imageId".into()), Value::Text(id.into()));
        }
        Value::Map(fields)
    }

    fn http(method: &str, path: &str, session: Option<&str>, body: &[u8]) -> Vec<u8> {
        let headers: Vec<(&str, &str)> = session.map(|id| ("X-Session", id)).into_iter().collect();
        http_with(method, path, &headers, body)
    }

    fn http_with(method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
        let headers: String = headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}\r\n"))
            .collect();
        let mut wire = format!(
            "{method} {path} HTTP/1.1\r\nHost: localhost\r\n{headers}Content-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        wire.extend_from_slice(body);
        wire
    }

    struct Reply {
        status: u16,
        headers: HashMap<String, String>,
        body: Vec<u8>,
    }

    impl Reply {
        /// Decodes the CBOR body; a JSON value is just a convenient tree to
        /// index into for assertions.
        fn value(&self) -> serde_json::Value {
            serde_cbor::from_slice(&self.body).unwrap()
        }
    }

    /// A logged-in test client: its session and envelope keys. Replies come
    /// back as if they were plain HTTP: the sealed status, content type
    /// (and `x-zstd`) and body.
    #[derive(Clone)]
    struct Client {
        target: Target,
        session_id: String,
        keys: Arc<(EnvelopeKey, EnvelopeKey)>,
        counter: Arc<AtomicU64>,
        /// Pairing logins only: the device id and key the server issued.
        device: Option<(String, Vec<u8>)>,
    }

    use crate::transport::{
        C2S_NONCE_PREFIX, COUNTER_LEN, EnvelopeKey, HANDSHAKE_COUNTER, S2C_NONCE_PREFIX,
        SessionKeys, Spake2Client, Transcript,
    };

    enum Login {
        Ok(Client),
        /// The server answered the handshake with an error.
        Refused(Reply),
        /// The server's key confirmation did not match: another secret.
        WrongSecret,
    }

    impl Login {
        fn client(self) -> Client {
            match self {
                Self::Ok(client) => client,
                Self::Refused(reply) => panic!("refused: {} {}", reply.status, reply.value()),
                Self::WrongSecret => panic!("wrong secret"),
            }
        }
    }

    /// A handshake answered by the server but not yet confirmed.
    struct StartedLogin {
        target: Target,
        session_id: String,
        keys: SessionKeys,
        mode: String,
    }

    impl StartedLogin {
        fn confirm_body(&self, name: Option<&str>) -> Vec<u8> {
            use serde_cbor::Value;
            let mut fields = std::collections::BTreeMap::from([
                (
                    Value::Text("vault".into()),
                    Value::Text(self.target.vault.into()),
                ),
                (
                    Value::Text("sessionId".into()),
                    Value::Text(self.session_id.clone()),
                ),
                (
                    Value::Text("confirm".into()),
                    Value::Bytes(self.keys.client_confirmation().to_vec()),
                ),
            ]);
            if let Some(name) = name {
                let sealed = EnvelopeKey::new(&self.keys.c2s, C2S_NONCE_PREFIX).seal(
                    HANDSHAKE_COUNTER,
                    self.session_id.as_bytes(),
                    name.as_bytes(),
                );
                fields.insert(Value::Text("name".into()), Value::Bytes(sealed));
            }
            cbor(&Value::Map(fields))
        }

        fn finish(self) -> Client {
            let pairing = self.mode == "pairing";
            let body = self.confirm_body(pairing.then_some("Test laptop"));
            let reply = request(
                self.target,
                &http("POST", "/v1/handshake/confirm", None, &body),
            );
            assert_eq!(reply.status, 200, "confirm: {}", reply.value());
            let value: serde_cbor::Value = serde_cbor::from_slice(&reply.body).unwrap();
            let sealed_device = match value {
                serde_cbor::Value::Map(map) => map
                    .get(&serde_cbor::Value::Text("device".into()))
                    .and_then(|device| match device {
                        serde_cbor::Value::Bytes(bytes) => Some(bytes.clone()),
                        _ => None,
                    }),
                _ => None,
            };
            assert_eq!(sealed_device.is_some(), pairing);
            let device = sealed_device.map(|sealed| {
                let plain = EnvelopeKey::new(&self.keys.s2c, S2C_NONCE_PREFIX)
                    .open(HANDSHAKE_COUNTER, self.session_id.as_bytes(), &sealed)
                    .unwrap();
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Device {
                    device_id: String,
                    #[serde(with = "serde_bytes")]
                    device_key: Vec<u8>,
                }
                let device: Device = serde_cbor::from_slice(&plain).unwrap();
                (device.device_id, device.device_key)
            });
            Client {
                device,
                ..Client::from_keys(self.target, self.session_id, &self.keys)
            }
        }
    }

    /// `POST /v1/handshake` for the target's vault; checks the server's
    /// confirmation like the real client does. The mount id is the SPAKE2
    /// server identity.
    fn try_start_login(
        target: Target,
        mode: &str,
        secret: &[u8],
        device_id: Option<&str>,
        zstd: bool,
    ) -> Result<StartedLogin, Login> {
        let instance_id = target.vault.to_string();
        let spake = Spake2Client::start(secret, &instance_id);
        let client_message = spake.message().to_vec();
        use serde_cbor::Value;
        let mut fields = std::collections::BTreeMap::from([
            (
                Value::Text("vault".into()),
                Value::Text(target.vault.into()),
            ),
            (Value::Text("mode".into()), Value::Text(mode.into())),
            (
                Value::Text("msg".into()),
                Value::Bytes(client_message.clone()),
            ),
            (Value::Text("zstd".into()), Value::Bool(zstd)),
        ]);
        if let Some(device_id) = device_id {
            fields.insert(
                Value::Text("deviceId".into()),
                Value::Text(device_id.into()),
            );
        }
        let reply = request(
            target,
            &http("POST", "/v1/handshake", None, &cbor(&Value::Map(fields))),
        );
        if reply.status != 200 {
            return Err(Login::Refused(reply));
        }
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Answer {
            session_id: String,
            #[serde(with = "serde_bytes")]
            msg: Vec<u8>,
            #[serde(with = "serde_bytes")]
            confirm: Vec<u8>,
        }
        let answer: Answer = serde_cbor::from_slice(&reply.body).unwrap();
        let transcript = Transcript {
            mode,
            device_id: device_id.unwrap_or_default(),
            zstd,
            instance_id: &instance_id,
            session_id: &answer.session_id,
            client_message: &client_message,
            server_message: &answer.msg,
        };
        let keys = spake
            .finish(&transcript, &answer.confirm)
            .map_err(|_| Login::WrongSecret)?;
        Ok(StartedLogin {
            target,
            session_id: answer.session_id,
            keys,
            mode: mode.to_string(),
        })
    }

    fn start_login(
        target: Target,
        mode: &str,
        secret: &[u8],
        device_id: Option<&str>,
        zstd: bool,
    ) -> StartedLogin {
        match try_start_login(target, mode, secret, device_id, zstd) {
            Ok(started) => started,
            Err(login) => {
                login.client();
                unreachable!()
            }
        }
    }

    fn login(target: Target, mode: &str, secret: &[u8], device_id: Option<&str>) -> Login {
        match try_start_login(target, mode, secret, device_id, false) {
            Ok(started) => Login::Ok(started.finish()),
            Err(login) => login,
        }
    }

    impl Client {
        /// Logs in to an open vault (SPAKE2 with an empty secret).
        fn auth(target: Target) -> Self {
            login(target, "open", b"", None).client()
        }

        /// The host's session: no handshake, keys from the owner credentials.
        fn owner(server: &VaultMount, target: Target) -> Self {
            let (session_id, key) = server.take_owner_credentials().unwrap();
            let keys = SessionKeys::owner(&key, &session_id);
            Self::from_keys(target, session_id, &keys)
        }

        fn from_keys(target: Target, session_id: String, keys: &SessionKeys) -> Self {
            Self {
                target,
                session_id,
                keys: Arc::new((
                    EnvelopeKey::new(&keys.c2s, C2S_NONCE_PREFIX),
                    EnvelopeKey::new(&keys.s2c, S2C_NONCE_PREFIX),
                )),
                counter: Arc::new(AtomicU64::new(0)),
                device: None,
            }
        }

        /// One sealed Protocol v5 `/v1/x` request and the counter it spent.
        fn envelope(&self, method: &str, path: &str, body: Option<Vec<u8>>) -> (u64, Vec<u8>) {
            let counter = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
            let method_code = match method {
                "GET" => EnvelopeMethod::Get as u8,
                "POST" => EnvelopeMethod::Post as u8,
                "DELETE" => EnvelopeMethod::Delete as u8,
                _ => 255,
            };
            let mut plain = Vec::with_capacity(3 + path.len() + body.as_ref().map_or(0, Vec::len));
            plain.push(method_code);
            plain.extend_from_slice(&(path.len() as u16).to_be_bytes());
            plain.extend_from_slice(path.as_bytes());
            if let Some(body) = body {
                plain.extend_from_slice(&body);
            }
            let mut sealed = counter.to_be_bytes().to_vec();
            sealed.extend_from_slice(&self.keys.0.seal(
                counter,
                self.session_id.as_bytes(),
                &plain,
            ));
            assert_eq!(&sealed[..COUNTER_LEN], counter.to_be_bytes());
            (
                counter,
                http_with(
                    "POST",
                    "/v1/x",
                    &[
                        ("X-Session", &self.session_id),
                        ("X-Vault", self.target.vault),
                    ],
                    &sealed,
                ),
            )
        }

        /// Opens a Protocol v5 `/v1/x` reply; a plaintext 401 passes through as is.
        fn open(&self, counter: u64, reply: Reply) -> Reply {
            if reply.status != 200 {
                return reply;
            }
            assert_eq!(reply.headers["content-type"], ENVELOPE);
            let plain = self
                .keys
                .1
                .open(counter, self.session_id.as_bytes(), &reply.body)
                .unwrap();
            assert!(plain.len() >= 4, "short binary reply");
            let status = u16::from_be_bytes([plain[0], plain[1]]);
            let flags = plain[2];
            let ct = ContentType::from_code(plain[3]).expect("valid content type code");
            let mut headers =
                HashMap::from([("content-type".to_string(), ct.as_str().to_string())]);
            if flags & 1 != 0 {
                headers.insert("x-zstd".to_string(), "1".to_string());
            }
            Reply {
                status,
                headers,
                body: plain[4..].to_vec(),
            }
        }

        fn get(&self, path: &str) -> Reply {
            let (counter, wire) = self.envelope("GET", path, None);
            self.open(counter, request(self.target, &wire))
        }

        fn send(&self, method: &str, path: &str, body: &impl Serialize) -> Reply {
            let (counter, wire) = self.envelope(method, path, Some(cbor(body)));
            self.open(counter, request(self.target, &wire))
        }
    }

    /// Sends one request on a fresh connection.
    fn request(target: Target, wire: &[u8]) -> Reply {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, target.port)).unwrap();
        stream.write_all(wire).unwrap();
        read_reply(&mut stream)
    }

    /// Reads exactly one Content-Length framed response, leaving the
    /// connection usable for the next request.
    fn read_reply(stream: &mut impl Read) -> Reply {
        let mut head = Vec::new();
        let mut byte = [0_u8; 1];
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).unwrap();
            head.push(byte[0]);
        }
        let head = String::from_utf8(head).unwrap();
        let mut lines = head.split("\r\n");
        let status = lines
            .next()
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        let headers: HashMap<String, String> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_string()))
            .collect();
        let mut body = vec![0_u8; headers["content-length"].parse().unwrap()];
        stream.read_exact(&mut body).unwrap();
        Reply {
            status,
            headers,
            body,
        }
    }
}
