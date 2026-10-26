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
//! `VaultStore` mutex as the embedder. This keeps the vault key and SQLite
//! lifecycle in one place and makes closing the store authoritative.

use crate::discovery::{announce, computer_name};
use crate::error::StoreError;
use crate::metadata::ImageInput;
use crate::store::{
    CategoryRecord, PairedDeviceRecord, ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter,
    ThumbnailSummarySort, VaultStore,
};
use crate::transport::{KEY_LEN, TAG_LEN};
use crossbeam_channel as channel;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Shutdown, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::ops::Deref;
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
pub const PROTOCOL_VERSION: u8 = 4;

const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;
/// How long a kept-alive connection may sit between requests (and how long
/// any single read inside a request may stall) before the thread gives up.
const IDLE_TIMEOUT: Duration = Duration::from_secs(15);
/// CBOR bodies below this size are sent as-is; zstd framing would eat most
/// of the saving and the round trip dominates anyway.
const ZSTD_MIN_BYTES: usize = 1024;
const CBOR: &str = "application/cbor";
/// Content type of every `/v1/x` envelope, request and response alike.
const ENVELOPE: &str = "application/octet-stream";

type Response = (u16, &'static str, Vec<u8>);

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
    fn from_config(config: &MountConfig) -> std::result::Result<Self, StoreError> {
        let default_permission =
            parse_permission(config.default_access.as_deref().unwrap_or("read"))?;
        let mut item_permissions = HashMap::new();
        for rule in &config.item_rules {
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
        store: Arc<Mutex<Option<VaultStore>>>,
        config: MountConfig,
    ) -> std::result::Result<VaultMount, StoreError> {
        let policy = AccessPolicy::from_config(&config)?;
        let (vault_id, pairing_required) = {
            let guard = store
                .lock()
                .map_err(|_| StoreError::Internal("vault mutex poisoned"))?;
            let vault = guard.as_ref().ok_or(StoreError::Internal("vault closed"))?;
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
        with_store(&self.state, VaultStore::list_paired_devices)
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
        let policy = AccessPolicy::from_config(&MountConfig {
            default_access: Some(default_access.to_string()),
            item_rules: item_rules.to_vec(),
            ..MountConfig::default()
        })?;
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
    store: Arc<Mutex<Option<VaultStore>>>,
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

fn reject_overloaded(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let (status, content_type, body) = error_response(503, "server_busy");
    let _ = write_response(&mut stream, status, content_type, &body, None, false);
}

fn handle_connection(mut stream: TcpStream, shared: Arc<Shared>) {
    // Without TCP_NODELAY, Nagle plus the peer's delayed ACK stalls every
    // small response on a reused connection by tens of milliseconds.
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(IDLE_TIMEOUT));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let peer = stream.peer_addr().ok();
    let client = peer
        .map(|address| address.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let ip = peer.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |address| address.ip());
    // Bytes read past the end of one request belong to the next one.
    let mut buffer = Vec::new();
    loop {
        let request = match read_request(&mut stream, &mut buffer) {
            Ok(Some(request)) => request,
            // The peer closed or idled out between requests: nothing to answer.
            Ok(None) => return,
            Err(_) => {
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
                let (status, content_type, body) = error_response(400, "bad_request");
                let _ = write_response(&mut stream, status, content_type, &body, None, false);
                return;
            }
        };
        let keep_alive = request.keep_alive;
        // Each request is checked against its vault's sharing on its own, so
        // a vault taken off the LAN is gone even on a connection opened before.
        let written = match (request.method.as_str(), request.path.as_str()) {
            ("POST", "/v1/x") => match request
                .headers
                .get("x-vault")
                .and_then(|vault| shared.mount_for(vault, ip))
            {
                Some(state) => serve_envelope(&mut stream, request, &state, &client),
                None => answer_plain(
                    &mut stream,
                    &shared.events,
                    None,
                    &request,
                    (404, error_response_body("vault_not_found"), None),
                    &client,
                ),
            },
            ("GET", "/v1/info") => {
                let (status, _, body) =
                    info_route(&shared, ip).unwrap_or_else(|_| error_response(500, "server_error"));
                answer_plain(
                    &mut stream,
                    &shared.events,
                    None,
                    &request,
                    (status, body, None),
                    &client,
                )
            }
            ("POST", "/v1/handshake" | "/v1/handshake/confirm") => {
                let (state, reply) = login_route(&shared, &request, ip, &client);
                answer_plain(
                    &mut stream,
                    &shared.events,
                    state.as_deref(),
                    &request,
                    reply,
                    &client,
                )
            }
            // Every data route answers only inside an envelope.
            _ => answer_plain(
                &mut stream,
                &shared.events,
                None,
                &request,
                (404, error_response_body("not_found"), None),
                &client,
            ),
        };
        if written.is_err() || !keep_alive {
            return;
        }
    }
}

/// The vault a login request is for; the rest of the body is the login's.
#[derive(Deserialize)]
struct VaultSelector {
    vault: String,
}

/// `/v1/handshake` and `/v1/handshake/confirm`, for the vault the body names
/// if `ip` may reach it.
fn login_route(
    shared: &Shared,
    request: &Request,
    ip: IpAddr,
    client: &str,
) -> (Option<Arc<ServerState>>, auth::PlainResponse) {
    let state = serde_cbor::from_slice::<VaultSelector>(&request.body)
        .ok()
        .and_then(|selector| shared.mount_for(&selector.vault, ip));
    let reply = match &state {
        Some(state) if request.path == "/v1/handshake" => {
            auth::handshake_route(state, &request.body, ip)
        }
        Some(state) => auth::confirm_route(state, &request.body, ip, client),
        None => (404, error_response_body("vault_not_found"), None),
    };
    (state, reply)
}

/// Writes a plaintext CBOR reply and reports it.
fn answer_plain(
    stream: &mut impl Write,
    events: &Option<ServerEventSender>,
    vault: Option<&ServerState>,
    request: &Request,
    (status, body, retry_after): auth::PlainResponse,
    client: &str,
) -> std::io::Result<()> {
    emit_to(
        events,
        ServerEvent::Request {
            method: request.method.clone(),
            path: request.path.clone(),
            status,
            bytes: body.len() as u64,
            client: client.to_string(),
            vault: vault.and_then(ServerState::label),
        },
    );
    write_response(stream, status, CBOR, &body, retry_after, request.keep_alive)
}

/// The inner request of a `/v1/x` envelope.
#[derive(Deserialize)]
struct SealedRequest {
    m: String,
    /// Path and query, e.g. `/v1/items?limit=100`.
    p: String,
    #[serde(default, with = "serde_bytes")]
    b: Option<Vec<u8>>,
}

/// `POST /v1/x`: opens the envelope in place, routes the inner request like
/// any other, and seals the reply in place under the same counter. Only a
/// missing session or an envelope that fails authentication is answered in
/// plaintext (401 `session`), which tells the client to handshake again.
fn serve_envelope(
    stream: &mut impl Write,
    mut request: Request,
    state: &ServerState,
    client: &str,
) -> std::io::Result<()> {
    let keep_alive = request.keep_alive;
    let opened = request
        .headers
        .get("x-session")
        .and_then(|id| state.auth.session(id, Instant::now()))
        .and_then(|session| {
            let (counter, plain) = session.open_request(&mut request.body).ok()?;
            let inner = serde_cbor::from_slice::<SealedRequest>(&request.body[plain]).ok()?;
            Some((session, counter, inner))
        });
    let Some((session, counter, inner)) = opened else {
        emit(
            state,
            ServerEvent::Request {
                method: request.method,
                path: request.path,
                status: 401,
                bytes: 0,
                client: client.to_string(),
                vault: state.label(),
            },
        );
        let body = error_response_body("session");
        return write_response(stream, 401, CBOR, &body, None, keep_alive);
    };
    let (path, raw_query) = inner.p.split_once('?').unwrap_or((&inner.p, ""));
    let routed = Request {
        method: inner.m,
        path: path.to_string(),
        query: parse_query(raw_query),
        headers: HashMap::new(),
        body: inner.b.unwrap_or_default(),
        keep_alive,
    };
    let (method, path) = (routed.method.clone(), routed.path.clone());
    let (status, content_type, body) = route(routed, state, session.caller);
    let (body, zstd) = compress(content_type, body, session.zstd);
    emit(
        state,
        ServerEvent::Request {
            method,
            path,
            status,
            bytes: body.len() as u64,
            client: client.to_string(),
            vault: state.label(),
        },
    );

    // One buffer: HTTP head, the CBOR reply head, then the body, sealed in
    // place from the CBOR head on. Its length is known before sealing.
    let reply_head = sealed_reply_head(status, content_type, zstd, body.len());
    let sealed_len = reply_head.len() + body.len() + TAG_LEN;
    let head = response_head(200, ENVELOPE, sealed_len, None, keep_alive);
    let mut wire = Vec::with_capacity(head.len() + sealed_len);
    wire.extend_from_slice(head.as_bytes());
    let from = wire.len();
    wire.extend_from_slice(&reply_head);
    wire.extend_from_slice(&body);
    drop(body);
    session.seal_response(counter, &mut wire, from);
    stream.write_all(&wire)
}

/// The CBOR map `{s: status, t: content type, z?: true, b: <body>}` up to
/// and including the head of `b`, so the body bytes follow without a copy
/// into a separate encoder. Hand-encoded: four short keys, fixed layout.
fn sealed_reply_head(status: u16, content_type: &str, zstd: bool, body_len: usize) -> Vec<u8> {
    let mut head = Vec::with_capacity(32 + content_type.len());
    head.push(0xA0 | if zstd { 4 } else { 3 });
    head.extend_from_slice(&[0x61, b's']);
    cbor_head(&mut head, 0, status as u64);
    head.extend_from_slice(&[0x61, b't']);
    cbor_head(&mut head, 3, content_type.len() as u64);
    head.extend_from_slice(content_type.as_bytes());
    if zstd {
        head.extend_from_slice(&[0x61, b'z', 0xF5]);
    }
    head.extend_from_slice(&[0x61, b'b']);
    cbor_head(&mut head, 2, body_len as u64);
    head
}

/// A CBOR data item head: major type and argument, shortest encoding.
fn cbor_head(out: &mut Vec<u8>, major: u8, value: u64) {
    let major = major << 5;
    if value < 24 {
        out.push(major | value as u8);
    } else if value <= u64::from(u8::MAX) {
        out.extend_from_slice(&[major | 24, value as u8]);
    } else if value <= u64::from(u16::MAX) {
        out.push(major | 25);
        out.extend_from_slice(&(value as u16).to_be_bytes());
    } else if value <= u64::from(u32::MAX) {
        out.push(major | 26);
        out.extend_from_slice(&(value as u32).to_be_bytes());
    } else {
        out.push(major | 27);
        out.extend_from_slice(&value.to_be_bytes());
    }
}

/// Applies the optional zstd encoding of a session that negotiated it. Only
/// CBOR is eligible: image bytes are already compressed. The compressed body
/// is kept only when it actually comes out smaller.
fn compress(content_type: &str, body: Vec<u8>, accepts_zstd: bool) -> (Vec<u8>, bool) {
    if !accepts_zstd || content_type != CBOR || body.len() < ZSTD_MIN_BYTES {
        return (body, false);
    }
    match zstd::bulk::compress(&body, 3) {
        Ok(compressed) if compressed.len() < body.len() => (compressed, true),
        _ => (body, false),
    }
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
    /// HTTP/1.1 keeps the connection open unless the client sends
    /// `Connection: close`; HTTP/1.0 only when it asks for keep-alive.
    keep_alive: bool,
}

fn invalid(message: &'static str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message)
}

/// Reads the next request off a kept-alive connection. `buffer` carries bytes
/// across calls, so anything read past this request's end is kept for the
/// next one. `Ok(None)` means the peer closed or idled out cleanly before
/// sending another request.
fn read_request(stream: &mut impl Read, buffer: &mut Vec<u8>) -> std::io::Result<Option<Request>> {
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
    let header_text =
        std::str::from_utf8(&buffer[..header_end]).map_err(|_| invalid("header utf8"))?;
    let mut lines = header_text.split("\r\n");
    let start = lines.next().ok_or_else(|| invalid("request line"))?;
    let mut start_parts = start.split_whitespace();
    let method = start_parts.next().unwrap_or_default().to_string();
    let target = start_parts.next().unwrap_or_default().to_string();
    let version = start_parts.next().unwrap_or_default();
    if method.is_empty()
        || target.is_empty()
        || !version.starts_with("HTTP/")
        || start_parts.next().is_some()
    {
        return Err(invalid("request line"));
    }
    let http_10 = version == "HTTP/1.0";
    let mut headers = HashMap::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Err(invalid("malformed header"));
        };
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || (name == "content-length" && headers.contains_key(&name)) {
            return Err(invalid("duplicate or empty header"));
        }
        headers.insert(name, value.trim().to_string());
    }
    if headers.contains_key("transfer-encoding") {
        return Err(invalid("transfer encoding unsupported"));
    }
    let content_length = headers
        .get("content-length")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| invalid("content length"))?
        .unwrap_or(0);
    let request_length = header_end
        .checked_add(content_length)
        .ok_or_else(|| invalid("request too large"))?;
    if request_length > MAX_REQUEST_BYTES {
        return Err(invalid("too large"));
    }
    let has_token = |token: &str| {
        headers.get("connection").is_some_and(|value| {
            value
                .split(',')
                .any(|part| part.trim().eq_ignore_ascii_case(token))
        })
    };
    let keep_alive = if http_10 {
        has_token("keep-alive")
    } else {
        !has_token("close")
    };
    // Read the rest of the body straight into place; reading exactly this
    // much never swallows the start of a pipelined next request.
    if buffer.len() < request_length {
        let filled = buffer.len();
        buffer.resize(request_length, 0);
        stream.read_exact(&mut buffer[filled..])?;
    }
    let body = buffer[header_end..request_length].to_vec();
    buffer.drain(..request_length);
    let (path, raw_query) = target.split_once('?').unwrap_or((&target, ""));
    Ok(Some(Request {
        method,
        path: path.to_string(),
        query: parse_query(raw_query),
        headers,
        body,
        keep_alive,
    }))
}

/// A comma-separated query parameter, when present.
fn comma_list(query: &HashMap<String, String>, key: &str) -> Option<Vec<String>> {
    query.get(key).map(|raw| {
        raw.split(',')
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    })
}

/// The data routes, reached only through an opened `/v1/x` envelope.
fn route(request: Request, state: &ServerState, caller: Caller) -> Response {
    let segments: Vec<&str> = request.path.trim_start_matches('/').split('/').collect();
    let result = match (request.method.as_str(), segments.as_slice()) {
        ("POST", ["v1", "images"]) => write_route(state, caller, |store| {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct InsertRequest {
                image_id: Option<String>,
                metadata_comment_json: String,
                image_type: String,
                #[serde(with = "serde_bytes")]
                image: Vec<u8>,
                #[serde(with = "serde_bytes")]
                thumbnail: Vec<u8>,
                created_at: Option<i64>,
            }
            let body: InsertRequest = decode(&request.body)?;
            let image_id = store.insert_image(ImageInput {
                id: body.image_id.as_deref(),
                metadata_comment_json: &body.metadata_comment_json,
                image_type: &body.image_type,
                image_bytes: &body.image,
                thumbnail_bytes: &body.thumbnail,
                created_at: body.created_at,
            })?;
            #[derive(Serialize)]
            #[serde(rename_all = "camelCase")]
            struct Inserted {
                image_id: String,
            }
            cbor_response(&Inserted { image_id })
        }),
        ("POST", ["v1", "categories"]) => write_route(state, caller, |store| {
            #[derive(Deserialize)]
            struct CategoryRequest {
                title: String,
            }
            let body: CategoryRequest = decode(&request.body)?;
            cbor_response(&CategoryId {
                category_id: store.add_category(&body.title)?,
            })
        }),
        ("DELETE", ["v1", "images", id]) => write_route(state, caller, |store| {
            cbor_response(&Deleted {
                deleted: store.delete_image(id)?,
            })
        }),
        ("DELETE", ["v1", "categories", id]) => write_route(state, caller, |store| {
            cbor_response(&Deleted {
                deleted: store.delete_category(id)?,
            })
        }),
        ("POST", ["v1", "images", image_id, "categories"]) => write_route(state, caller, |store| {
            let body: CategoryId = decode(&request.body)?;
            store.assign_image_to_category(image_id, &body.category_id)?;
            #[derive(Serialize)]
            struct Assigned {
                assigned: bool,
            }
            cbor_response(&Assigned { assigned: true })
        }),
        ("GET", ["v1", "items"]) => {
            with_store(state, |store| load_items(store, &request.query)).and_then(|mut page| {
                let policy = state.policy(caller);
                if !policy.is_unrestricted() {
                    retain_readable(
                        &policy,
                        &mut page.items,
                        &mut page.total,
                        &mut page.next_offset,
                        |item| &item.0,
                    );
                    // Hidden rows must not leak the titles they referenced.
                    let referenced: HashSet<&String> =
                        page.items.iter().flat_map(|item| &item.4).collect();
                    page.categories.retain(|id, _| referenced.contains(id));
                }
                cbor_response(&page)
            })
        }
        ("GET", ["v1", "categories"]) => {
            // Category rows currently expose aggregate counts without their
            // member IDs. Until ACL predicates move into SQL, suppress this
            // aggregate under a restrictive item policy rather than leak it.
            if state.policy(caller).is_unrestricted() {
                with_store(state, VaultStore::load_categories)
                    .and_then(|categories| cbor_response(&categories))
            } else {
                cbor_response(&Vec::<CategoryRecord>::new())
            }
        }
        // Tags as (text, type, image count) tuples; a tag's images load on
        // demand from `/v1/tags/images`, so this list stays small.
        ("GET", ["v1", "tags"]) => {
            let policy = state.policy(caller);
            with_store(state, |store| {
                store.load_tag_counts(|image_id| {
                    policy.permits_item(image_id, RemotePermission::Read)
                })
            })
            .and_then(|tags| cbor_response(&tags))
        }
        // The ids of one tag's images, newest first.
        ("GET", ["v1", "tags", "images"]) => {
            let (Some(caption_type), Some(text)) =
                (request.query.get("type"), request.query.get("text"))
            else {
                return error_response(400, "bad_request");
            };
            with_store(state, |store| {
                store.find_image_ids_by_caption(caption_type, text)
            })
            .and_then(|mut ids| {
                let policy = state.policy(caller);
                ids.retain(|id| policy.permits_item(id, RemotePermission::Read));
                cbor_response(&ids)
            })
        }
        ("GET", ["v1", "changes"]) => changes_route(state, &request.query),
        ("GET", ["v1", "images", id, "metadata"]) if is_readable(state, caller, id) => {
            with_store(state, |store| store.load_image_metadata_json(id)).and_then(|json| {
                match json {
                    // The stored JSON text travels verbatim as a CBOR string: clients
                    // re-embed it in PNGs, so key order and spacing must survive.
                    Some(json) => cbor_response(&json),
                    None => Ok(error_response(404, "not_found")),
                }
            })
        }
        ("GET", ["v1", "images", id, "thumbnail"]) if is_readable(state, caller, id) => {
            with_store(state, |store| store.load_thumbnail(id)).map(|thumbnail| match thumbnail {
                Some(bytes) => (200, sniff_image_type(&bytes), bytes),
                None => error_response(404, "not_found"),
            })
        }
        // One image's captions in the store's order, as (type, texts) runs.
        ("GET", ["v1", "images", id, "captions"]) if is_readable(state, caller, id) => {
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
                cbor_response(&runs)
            })
        }
        ("GET", ["v1", "images", id, "full"]) if is_readable(state, caller, id) => {
            with_store(state, |store| {
                let (mime, bytes, _) = store.load_full_image_bytes(id)?;
                Ok((200, content_type(&mime), bytes))
            })
        }
        _ => Ok(error_response(404, "not_found")),
    };
    match result {
        Ok(response) => response,
        // Client faults get distinct statuses so remote backends can show
        // actionable messages instead of a generic server error.
        Err(StoreError::WriteDenied) => error_response(403, "forbidden"),
        Err(StoreError::InvalidMetadata(_)) => error_response(400, "bad_request"),
        Err(StoreError::Db(error)) if crate::error::is_read_only_db_error(&error) => {
            error_response(409, "read_only_vault")
        }
        Err(_) => error_response(500, "server_error"),
    }
}

/// One gallery row: id, created_at, primary caption, search text and
/// category ids. Tuples go out as CBOR arrays, so no row repeats field names;
/// category titles travel once per page instead of once per row. The search
/// text (lowercase captions, then category titles, one per line) lets the
/// client filter its cached gallery as the user types; the captions
/// themselves load per image from `/v1/images/{id}/captions`.
type ItemRow = (String, i64, Option<String>, String, Vec<String>);

#[derive(Serialize)]
struct ItemPage {
    items: Vec<ItemRow>,
    total: usize,
    next_offset: Option<usize>,
    /// Title of every category the rows reference, by id.
    categories: HashMap<String, String>,
}

/// `GET /v1/items`: one page of gallery rows, by `ids` (in that order) or by
/// the date/category/caption/search filters, without image bytes.
fn load_items(
    store: &VaultStore,
    query: &HashMap<String, String>,
) -> std::result::Result<ItemPage, StoreError> {
    let (limit, offset, category) = page_params(query)?;
    let summaries = match comma_list(query, "ids") {
        Some(ids) => store.load_thumbnail_summary_by_ids(&ids, limit, offset)?,
        None => store.load_filtered_thumbnail_summary(
            &summary_filter(query)?,
            limit,
            offset,
            category.as_deref(),
        )?,
    };
    let mut categories = HashMap::new();
    let mut items = Vec::with_capacity(summaries.items.len());
    for summary in summaries.items {
        let category_ids = summary
            .categories
            .into_iter()
            .map(|category| {
                categories
                    .entry(category.id.clone())
                    .or_insert(category.title);
                category.id
            })
            .collect();
        items.push((
            summary.id,
            summary.created_at,
            summary.primary_caption,
            summary.search_text,
            category_ids,
        ));
    }
    Ok(ItemPage {
        items,
        total: summaries.total,
        next_offset: summaries.next_offset,
        categories,
    })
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
fn info_route(shared: &Shared, ip: IpAddr) -> std::result::Result<Response, StoreError> {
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
            let writable = state
                .policy(Caller::Client)
                .permits_item("__vault_write__", RemotePermission::Write);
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
    cbor_response(&Info {
        protocol_version: PROTOCOL_VERSION,
        instance_id: &shared.instance_id,
        computer_name: &shared.computer_name,
        vaults,
    })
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
    action: impl FnOnce(&VaultStore) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    if !state
        .policy(caller)
        .permits_item("__vault_write__", RemotePermission::Write)
    {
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
    query: &HashMap<String, String>,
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
    cbor_response(&Changes { cursor })
}

/// Runs `action` under the store lock. Every reader in the server, and the
/// embedder, waits on that lock, so `action` only reads the store: encoding,
/// compression and ACL filtering happen on its result, after the lock is gone.
fn with_store<T>(
    state: &ServerState,
    action: impl FnOnce(&VaultStore) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    let guard = state
        .store
        .lock()
        .map_err(|_| StoreError::Internal("vault mutex poisoned"))?;
    let store = guard.as_ref().ok_or(StoreError::Internal("vault closed"))?;
    action(store)
}

fn page_params(
    query: &HashMap<String, String>,
) -> std::result::Result<(usize, usize, Option<String>), StoreError> {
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
        query.get("categoryId").cloned(),
    ))
}

/// The store rejects a caption type without text (or the reverse) as
/// invalid, which answers 400 like any other malformed filter. `search` is a
/// case-insensitive substring of any caption or category title.
fn summary_filter(
    query: &HashMap<String, String>,
) -> std::result::Result<ThumbnailSummaryFilter, StoreError> {
    let sort = match query.get("sort").map(String::as_str).unwrap_or("newest") {
        "newest" => ThumbnailSummarySort::Newest,
        "oldest" => ThumbnailSummarySort::Oldest,
        "caption_asc" => ThumbnailSummarySort::CaptionAsc,
        "caption_desc" => ThumbnailSummarySort::CaptionDesc,
        _ => return Err(StoreError::InvalidMetadata("summary sort")),
    };
    let category_mode = match query
        .get("categoryMode")
        .map(String::as_str)
        .unwrap_or("any")
    {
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
    Ok(ThumbnailSummaryFilter {
        min_created_at,
        sort,
        category_mode,
        category_ids: comma_list(query, "categoryIds").unwrap_or_default(),
        caption_type: query.get("captionType").cloned(),
        caption_text: query.get("captionText").cloned(),
        search: query.get("search").cloned(),
    })
}

fn decode<'de, T: Deserialize<'de>>(body: &'de [u8]) -> std::result::Result<T, StoreError> {
    serde_cbor::from_slice(body).map_err(|_| StoreError::InvalidMetadata("request body"))
}

fn cbor_response(value: &impl Serialize) -> std::result::Result<Response, StoreError> {
    serde_cbor::to_vec(value)
        .map(|bytes| (200, CBOR, bytes))
        .map_err(|_| StoreError::Internal("cbor encode"))
}

fn error_response(status: u16, code: &str) -> Response {
    (status, CBOR, error_response_body(code))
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

fn content_type(mime: &str) -> &'static str {
    match mime {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

/// Thumbnails are stored without a type: the app writes PNGs, but network
/// clients may upload any image, so the magic bytes decide.
fn sniff_image_type(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "image/png"
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        "image/webp"
    } else {
        "application/octet-stream"
    }
}

/// Writes the status line, headers, and body as one buffer: with Nagle off,
/// separate writes would leave as separate segments.
fn write_response(
    stream: &mut impl Write,
    status: u16,
    content_type: &str,
    body: &[u8],
    retry_after: Option<u64>,
    keep_alive: bool,
) -> std::io::Result<()> {
    let head = response_head(status, content_type, body.len(), retry_after, keep_alive);
    let mut wire = Vec::with_capacity(head.len() + body.len());
    wire.extend_from_slice(head.as_bytes());
    wire.extend_from_slice(body);
    stream.write_all(&wire)
}

/// Status line and headers; `retry_after` (seconds) goes on 429s.
fn response_head(
    status: u16,
    content_type: &str,
    content_length: usize,
    retry_after: Option<u64>,
    keep_alive: bool,
) -> String {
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
    let retry_after = retry_after
        .map(|seconds| format!("Retry-After: {seconds}\r\n"))
        .unwrap_or_default();
    format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {content_length}\r\nConnection: {connection}\r\n{retry_after}\r\n"
    )
}

fn parse_query(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|part| {
            part.split_once('=')
                .or_else(|| (!part.is_empty()).then_some((part, "")))
        })
        .map(|(key, value)| (percent_decode(key), percent_decode(value)))
        .collect()
}

fn percent_decode(value: &str) -> String {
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
    String::from_utf8_lossy(&out).into_owned()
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
    use crate::store::LockMode;
    use rusqlite::Connection;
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

        let request = read_request(&mut Cursor::new(wire), &mut Vec::new())
            .unwrap()
            .unwrap();

        assert_eq!(request.body, b"{}");
        assert_eq!(
            request.query.get("source").map(String::as_str),
            Some("test")
        );
    }

    #[test]
    fn request_parser_keeps_pipelined_bytes_for_the_next_request() {
        let wire = b"POST /v1/a HTTP/1.1\r\nContent-Length: 3\r\n\r\nabcGET /v1/b HTTP/1.1\r\nConnection: close\r\n\r\n";
        let mut stream = Cursor::new(wire);
        let mut buffer = Vec::new();

        let first = read_request(&mut stream, &mut buffer).unwrap().unwrap();
        let second = read_request(&mut stream, &mut buffer).unwrap().unwrap();

        assert_eq!(
            (first.path.as_str(), first.body.as_slice()),
            ("/v1/a", &b"abc"[..])
        );
        assert!(first.keep_alive);
        assert_eq!(second.path, "/v1/b");
        assert!(!second.keep_alive);
        // A clean EOF between requests is not a parse error.
        assert!(read_request(&mut stream, &mut buffer).unwrap().is_none());
    }

    #[test]
    fn request_parser_rejects_conflicting_message_framing() {
        let wire =
            b"POST /v1/handshake HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}";

        let error = read_request(&mut Cursor::new(wire), &mut Vec::new())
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

        let error = read_request(&mut Cursor::new(wire), &mut Vec::new())
            .err()
            .unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn thumbnail_types_come_from_their_magic_bytes() {
        assert_eq!(sniff_image_type(b"\x89PNG\r\n\x1a\n...."), "image/png");
        assert_eq!(sniff_image_type(&[0xFF, 0xD8, 0xFF, 0xE0]), "image/jpeg");
        assert_eq!(sniff_image_type(b"RIFF\0\0\0\0WEBPVP8 "), "image/webp");
        assert_eq!(
            sniff_image_type(b"RIFF\0\0\0\0WAVE"),
            "application/octet-stream"
        );
        assert_eq!(sniff_image_type(b""), "application/octet-stream");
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
        assert_eq!(info["protocolVersion"], 4);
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
            with_store_result(&archive, VaultStore::vault_id)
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
                serde_cbor::from_slice(&info_route(&hub.0.shared, lan_peer).unwrap().2).unwrap();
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
            let request = read_request(
                &mut Cursor::new(http("POST", "/v1/handshake", None, &body)),
                &mut Vec::new(),
            )
            .unwrap()
            .unwrap();
            login_route(&hub.0.shared, &request, lan_peer, "192.168.1.77:5000").1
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
        // Captions sort type first, then newest first: "cat" came after
        // "blue sky" in the prompt, so it is the primary caption.
        assert_eq!(
            page["items"][2],
            json!(["a", 1, "cat", "cat\nblue sky\nshared", [shared]])
        );
        assert_eq!(
            owner.get("/v1/images/a/captions").value(),
            json!([["generic", ["cat", "blue sky"]]])
        );
        assert_eq!(owner.get("/v1/images/missing/captions").value(), json!([]));
        assert_eq!(
            page["categories"],
            json!({ shared.as_str(): "shared", private.as_str(): "private" })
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
        assert_eq!(page["categories"], json!({ shared.as_str(): "shared" }));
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
        let titles = &page["categories"];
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
            let categories = row[4].as_array().unwrap().iter().map(|id| {
                titles[id.as_str().unwrap()]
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
    fn sealed_reply_heads_are_the_cbor_serde_reads() {
        #[derive(Deserialize, Debug, PartialEq)]
        struct Reply {
            s: u16,
            t: String,
            z: Option<bool>,
            #[serde(with = "serde_bytes")]
            b: Vec<u8>,
        }
        for (status, zstd, len) in [
            (200, false, 0),
            (404, true, 23),
            (500, false, 24),
            (200, true, 70_000),
        ] {
            let body = vec![7_u8; len];
            let mut encoded = sealed_reply_head(status, CBOR, zstd, len);
            encoded.extend_from_slice(&body);
            let reply: Reply = serde_cbor::from_slice(&encoded).unwrap();
            assert_eq!(
                reply,
                Reply {
                    s: status,
                    t: CBOR.to_string(),
                    z: zstd.then_some(true),
                    b: body,
                }
            );
        }
        let mut long = Vec::new();
        cbor_head(&mut long, 2, 5_000_000_000);
        assert_eq!(long, [0x5B, 0, 0, 0, 1, 0x2A, 0x05, 0xF2, 0]);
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
    ) -> Arc<Mutex<Option<VaultStore>>> {
        let connection = Connection::open(dir.path().join(file)).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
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

    fn with_server_store(server: &VaultMount, action: impl FnOnce(&VaultStore)) {
        with_store_result(server, action);
    }

    fn with_store_result<T>(server: &VaultMount, action: impl FnOnce(&VaultStore) -> T) -> T {
        action(server.state.store.lock().unwrap().as_ref().unwrap())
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

        /// One sealed `/v1/x` request and the counter it spent.
        fn envelope(&self, method: &str, path: &str, body: Option<Vec<u8>>) -> (u64, Vec<u8>) {
            use serde_cbor::Value;
            let counter = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
            let mut fields = std::collections::BTreeMap::from([
                (Value::Text("m".into()), Value::Text(method.into())),
                (Value::Text("p".into()), Value::Text(path.into())),
            ]);
            if let Some(body) = body {
                fields.insert(Value::Text("b".into()), Value::Bytes(body));
            }
            let plain = cbor(&Value::Map(fields));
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

        /// Opens a `/v1/x` reply; a plaintext 401 passes through as is.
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
            #[derive(Deserialize)]
            struct Sealed {
                s: u16,
                t: String,
                z: Option<bool>,
                #[serde(with = "serde_bytes")]
                b: Vec<u8>,
            }
            let sealed: Sealed = serde_cbor::from_slice(&plain).unwrap();
            let mut headers = HashMap::from([("content-type".to_string(), sealed.t)]);
            if sealed.z == Some(true) {
                headers.insert("x-zstd".to_string(), "1".to_string());
            }
            Reply {
                status: sealed.s,
                headers,
                body: sealed.b,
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
