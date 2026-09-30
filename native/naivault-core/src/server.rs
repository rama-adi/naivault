//! Small, dependency-light HTTP server for the unlocked vault store.
//!
//! It deliberately owns no SQLite connection: every request borrows the same
//! `VaultStore` mutex as the embedder. This keeps the vault key and SQLite
//! lifecycle in one place and makes closing the store authoritative.

use crate::discovery::{announce, computer_name};
use crate::error::StoreError;
use crate::metadata::ImageInput;
use crate::store::{
    CategoryRecord, ThumbnailSummaryCategoryMode, ThumbnailSummaryFilter, ThumbnailSummarySort,
    VaultStore,
};
use base64::Engine;
use crossbeam_channel as channel;
use rand::RngCore;
use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock, RwLockReadGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;

#[derive(Debug, Clone, Default)]
pub struct ServerConfig {
    /// `None` (or `Some(0)`) asks the OS for an available port.
    pub port: Option<u16>,
    /// When set, clients must POST this password to `/v1/auth` before any
    /// data route answers.
    pub password: Option<String>,
    /// Default access for items without a specific rule: `none`, `read`, or
    /// `write`. Defaults to read.
    pub default_access: Option<String>,
    pub item_rules: Vec<ServerAccessRule>,
    /// Bind only to loopback unless the host explicitly opens the vault to
    /// the LAN; also controls discovery responders.
    pub lan_enabled: bool,
    /// Vault file name (e.g. `archive.naivl`) advertised via discovery so
    /// remote scanners can label the entry. Purely cosmetic metadata.
    pub vault_file_name: Option<String>,
    /// When set, auths and served requests are reported here for dashboards.
    pub events: Option<ServerEventSender>,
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
    if let Some(events) = &state.events {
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

    /// Waits until the cursor moves past `since`. `None` means the timeout
    /// elapsed with no change; the caller answers with an unchanged reply so
    /// the client can simply poll again.
    fn wait_after(&self, since: u64, timeout: Duration) -> Option<u64> {
        let mut cursor = self
            .cursor
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *cursor > since {
            return Some(*cursor);
        }
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            let (guard, _) = self
                .signal
                .wait_timeout(cursor, deadline - now)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            cursor = guard;
            if *cursor > since {
                return Some(*cursor);
            }
        }
    }
}

#[derive(Debug, Clone)]
pub struct ServerAccessRule {
    pub image_id: String,
    pub access: String,
}

#[derive(Debug, Clone)]
pub struct ServerInfo {
    pub running: bool,
    pub port: Option<u16>,
    pub local_address: Option<String>,
    pub network_addresses: Vec<String>,
    pub lan_enabled: bool,
    pub auth_required: bool,
    /// The exact mDNS instance name LAN devices see when scanning, set only
    /// while the server is running with LAN discovery enabled.
    pub discoverable_as: Option<String>,
}

/// Wire protocol version shared with the UDP discovery payloads.
pub const PROTOCOL_VERSION: u8 = 1;

const MAX_REQUEST_BYTES: usize = 128 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_CONCURRENT_CONNECTIONS: usize = 64;

type Response = (u16, &'static str, Vec<u8>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)] // Reserved for the write route/ACL rollout after read-only v1.
pub(crate) enum RemotePermission {
    None,
    Read,
    Write,
}

/// The read path is intentionally centralized here.  The v1 policy is
/// default-allow for reads; later client/item ACL records can replace this
/// implementation without changing routes.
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
    fn from_config(config: &ServerConfig) -> std::result::Result<Self, StoreError> {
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
        // `write` is reserved for a future mutation route, but it already
        // grants read access to every item. It must not trigger conservative
        // category suppression for otherwise unrestricted LAN clients.
        matches!(
            self.default_permission,
            RemotePermission::Read | RemotePermission::Write
        ) && self.item_permissions.is_empty()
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

pub struct ServerHandle {
    shutdown: Arc<AtomicBool>,
    /// Shared server state; `update_access` writes the policy through it
    /// while request threads read it per request.
    state: Arc<ServerState>,
    /// The HTTP accept loop, plus the discovery responder when the server is
    /// LAN-visible. All threads observe the same shutdown flag.
    joins: Vec<JoinHandle<()>>,
    pub(crate) info: ServerInfo,
}

impl ServerHandle {
    /// Stops the server and waits for its threads to finish. The actual
    /// release lives in [`Drop`], so this consuming method exists purely as
    /// an explicit call-site marker: passing the handle here always frees
    /// the ports before returning.
    pub fn stop(self) {}

    /// Replaces the access policy without restarting: the port, discovery
    /// announcement, and bearer token stay exactly as clients know them.
    pub fn update_access(
        &self,
        default_access: &str,
        item_rules: &[ServerAccessRule],
    ) -> std::result::Result<(), StoreError> {
        let policy = AccessPolicy::from_config(&ServerConfig {
            default_access: Some(default_access.to_string()),
            item_rules: item_rules.to_vec(),
            ..ServerConfig::default()
        })?;
        self.state.set_policy(policy);
        Ok(())
    }

    /// Reports an embedder-side mutation. Host apps write through the shared
    /// store directly, bypassing HTTP, so without this nudge the server could
    /// not tell long-poll watchers that anything happened.
    pub fn notify_change(&self) {
        self.state.changes.publish();
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::Release);
        // Wake the blocking accept call so shutdown does not need a polling
        // timer on every request. LAN listeners also accept loopback traffic.
        if let Some(port) = self.info.port {
            let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
            let _ = TcpStream::connect_timeout(&address, Duration::from_millis(100));
        }
        // Joining is what makes the guarantee real: only once these return
        // are the HTTP listener and every discovery responder socket closed,
        // so the ports are rebindable the moment the handle is gone — no
        // matter whether the handle was stopped explicitly or merely
        // dropped (session replaced, object collected, app quitting).
        for join in self.joins.drain(..) {
            let _ = join.join();
        }
    }
}

impl From<&ServerHandle> for ServerInfo {
    fn from(handle: &ServerHandle) -> Self {
        Self {
            running: true,
            port: handle.info.port,
            local_address: handle.info.local_address.clone(),
            network_addresses: handle.info.network_addresses.clone(),
            lan_enabled: handle.info.lan_enabled,
            auth_required: handle.info.auth_required,
            discoverable_as: handle.info.discoverable_as.clone(),
        }
    }
}

/// Events a running server emits for hosts that want live status (the CLI
/// dashboard). Nothing subscribes by default; the channel simply fills to its
/// bound and drops events, so the request hot path never blocks.
#[derive(Debug, Clone)]
pub enum ServerEvent {
    /// A client exchanged its password (or claimed the open-vault handshake)
    /// and received a bearer token. `client` labels the socket, e.g.
    /// `127.0.0.1:50123`.
    Authenticated { client: String },
    /// One served request: method, path, HTTP status, response bytes.
    Request {
        method: String,
        path: String,
        status: u16,
        bytes: u64,
        client: String,
    },
}

struct ServerState {
    store: Arc<Mutex<Option<VaultStore>>>,
    password_hash: Option<[u8; 32]>,
    bearer_token: String,
    /// Guarded by a lock so hosts can tighten or relax access while the
    /// server keeps serving on the same port with the same bearer token.
    policy: RwLock<AccessPolicy>,
    /// Mutation cursor long-polled by `/v1/changes`.
    changes: ChangeFeed,
    /// `None` when the host did not ask for events; sending then is a no-op.
    events: Option<ServerEventSender>,
    /// Labels reported by `/v1/info` so clients can name the vault without a
    /// LAN scan. Cosmetic, like the discovery announcement they mirror.
    vault_file_name: Option<String>,
    computer_name: String,
}

impl ServerState {
    fn policy(&self) -> RwLockReadGuard<'_, AccessPolicy> {
        self.policy
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn set_policy(&self, policy: AccessPolicy) {
        *self
            .policy
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = policy;
    }
}

pub fn start(
    store: Arc<Mutex<Option<VaultStore>>>,
    config: ServerConfig,
) -> std::result::Result<ServerHandle, StoreError> {
    let port = config.port.unwrap_or(0);
    let lan_enabled = config.lan_enabled;
    let bind_address = if lan_enabled {
        Ipv4Addr::UNSPECIFIED
    } else {
        Ipv4Addr::LOCALHOST
    };
    let listener = TcpListener::bind((bind_address, port)).map_err(StoreError::server)?;
    let bound_port = listener.local_addr().map_err(StoreError::server)?.port();

    let policy = AccessPolicy::from_config(&config)?;
    let mut token_bytes = [0_u8; 32];
    rand::thread_rng().fill_bytes(&mut token_bytes);
    let bearer_token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(token_bytes);
    let password_hash = config
        .password
        .filter(|value| !value.is_empty())
        .map(|password| {
            let digest = Sha256::digest(password.as_bytes());
            let mut hash = [0_u8; 32];
            hash.copy_from_slice(&digest);
            hash
        });
    let auth_required = password_hash.is_some();
    let state = Arc::new(ServerState {
        store,
        password_hash,
        bearer_token,
        policy: RwLock::new(policy),
        changes: ChangeFeed::default(),
        events: config.events,
        vault_file_name: config.vault_file_name.clone(),
        computer_name: computer_name(),
    });
    let shutdown = Arc::new(AtomicBool::new(false));
    let loop_shutdown = shutdown.clone();
    let serve_state = state.clone();
    let join = thread::Builder::new()
        .name("naivault-http-server".to_string())
        .spawn(move || serve(listener, serve_state, loop_shutdown))
        .map_err(StoreError::server)?;
    let mut joins = vec![join];

    // LAN discovery is best effort: if the mDNS daemon or the network refuse
    // us, the server keeps running but stays undiscoverable. Loopback servers
    // never announce themselves, so they spawn no responder.
    let mut discoverable_as = None;
    if lan_enabled {
        let announcement = announce(
            bound_port,
            auth_required,
            config.vault_file_name.as_deref(),
            shutdown.clone(),
        );
        joins.extend(announcement.join);
        discoverable_as = Some(announcement.advertised_as);
    }

    let local_address = format!("http://127.0.0.1:{bound_port}");
    let network_addresses = if lan_enabled {
        local_ipv4_addresses()
            .into_iter()
            .map(|address| format!("http://{address}:{bound_port}"))
            .collect()
    } else {
        Vec::new()
    };
    Ok(ServerHandle {
        shutdown,
        state,
        joins,
        info: ServerInfo {
            running: true,
            port: Some(bound_port),
            local_address: Some(local_address),
            network_addresses,
            lan_enabled,
            auth_required,
            discoverable_as,
        },
    })
}

fn serve(listener: TcpListener, state: Arc<ServerState>, shutdown: Arc<AtomicBool>) {
    let active_connections = Arc::new(AtomicUsize::new(0));
    while !shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if shutdown.load(Ordering::Acquire) {
                    break;
                }
                let Some(connection) = ConnectionGuard::try_acquire(active_connections.clone())
                else {
                    reject_overloaded(stream);
                    continue;
                };
                let state = state.clone();
                let _ = thread::Builder::new().spawn(move || {
                    let _connection = connection;
                    handle_connection(stream, state);
                });
            }
            Err(_) => break,
        }
    }
}

/// Keeps slow or malicious peers from creating an unbounded number of OS
/// threads. The guard releases its slot even when request handling returns
/// early after a parse or socket error.
struct ConnectionGuard {
    active: Arc<AtomicUsize>,
}

impl ConnectionGuard {
    fn try_acquire(active: Arc<AtomicUsize>) -> Option<Self> {
        active
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |count| {
                (count < MAX_CONCURRENT_CONNECTIONS).then_some(count + 1)
            })
            .ok()
            .map(|_| Self { active })
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::Release);
    }
}

fn reject_overloaded(mut stream: TcpStream) {
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let _ = write_response(
        &mut stream,
        503,
        "application/json",
        br#"{"error":"server_busy"}"#,
    );
}

fn handle_connection(mut stream: TcpStream, state: Arc<ServerState>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(15)));
    let client = stream
        .peer_addr()
        .map(|address| address.to_string())
        .unwrap_or_else(|_| "unknown".to_string());
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(_) => {
            let response = (400, "text/plain", b"Bad Request".to_vec());
            emit(
                &state,
                ServerEvent::Request {
                    method: String::new(),
                    path: String::new(),
                    status: 400,
                    bytes: 0,
                    client,
                },
            );
            let _ = write_response(&mut stream, response.0, response.1, &response.2);
            return;
        }
    };
    let method = request.method.clone();
    let path = request.path.clone();
    let response = route(request, &state, &client);
    let (status, content_type, body) = &response;
    emit(
        &state,
        ServerEvent::Request {
            method,
            path,
            status: *status,
            bytes: body.len() as u64,
            client,
        },
    );
    let _ = write_response(&mut stream, *status, content_type, body);
}

struct Request {
    method: String,
    path: String,
    query: HashMap<String, String>,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

fn read_request(stream: &mut impl Read) -> std::io::Result<Request> {
    let mut bytes = Vec::with_capacity(4096);
    let mut chunk = [0_u8; 4096];
    let header_end;
    let mut search_from = 0;
    loop {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "headers",
            ));
        }
        bytes.extend_from_slice(&chunk[..count]);
        if let Some(index) = bytes[search_from..]
            .windows(4)
            .position(|value| value == b"\r\n\r\n")
        {
            header_end = search_from + index + 4;
            if header_end > MAX_HEADER_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "headers too large",
                ));
            }
            break;
        }
        if bytes.len() > MAX_HEADER_BYTES {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "headers too large",
            ));
        }
        // The delimiter can straddle two reads, so retain the final three
        // bytes in the next search while avoiding a quadratic full rescan.
        search_from = bytes.len().saturating_sub(3);
    }
    let header_text = std::str::from_utf8(&bytes[..header_end])
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "header utf8"))?;
    let mut lines = header_text.split("\r\n");
    let start = lines
        .next()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "request line"))?;
    let mut start_parts = start.split_whitespace();
    let method = start_parts.next().unwrap_or_default().to_string();
    let target = start_parts.next().unwrap_or_default().to_string();
    let version = start_parts.next().unwrap_or_default();
    if method.is_empty()
        || target.is_empty()
        || !version.starts_with("HTTP/")
        || start_parts.next().is_some()
    {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "request line",
        ));
    }
    let mut headers = HashMap::new();
    for line in lines.filter(|line| !line.is_empty()) {
        let Some((name, value)) = line.split_once(':') else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "malformed header",
            ));
        };
        let name = name.trim().to_ascii_lowercase();
        if name.is_empty() || (name == "content-length" && headers.contains_key(&name)) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "duplicate or empty header",
            ));
        }
        headers.insert(name, value.trim().to_string());
    }
    if headers.contains_key("transfer-encoding") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "transfer encoding unsupported",
        ));
    }
    let content_length = headers
        .get("content-length")
        .map(|value| value.parse::<usize>())
        .transpose()
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "content length"))?
        .unwrap_or(0);
    let request_length = header_end
        .checked_add(content_length)
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "request too large"))?;
    if request_length > MAX_REQUEST_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "too large",
        ));
    }
    while bytes.len() < request_length {
        let count = stream.read(&mut chunk)?;
        if count == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "body",
            ));
        }
        bytes.extend_from_slice(&chunk[..count]);
    }
    let (path, raw_query) = target.split_once('?').unwrap_or((&target, ""));
    Ok(Request {
        method,
        path: path.to_string(),
        query: parse_query(raw_query),
        headers,
        body: bytes[header_end..header_end + content_length].to_vec(),
    })
}

/// The comma-separated `ids` query parameter, when present.
fn id_list(query: &HashMap<String, String>) -> Option<Vec<String>> {
    query.get("ids").map(|raw| {
        raw.split(',')
            .filter(|id| !id.is_empty())
            .map(ToOwned::to_owned)
            .collect()
    })
}

fn route(request: Request, state: &ServerState, client: &str) -> Response {
    if request.method == "GET" && request.path == "/v1/info" {
        let mode = if state
            .policy()
            .permits_item("__vault_write__", RemotePermission::Write)
        {
            "write"
        } else {
            "read-only"
        };
        // `fileName` and `computerName` are newer additions; clients must
        // tolerate their absence when talking to older servers.
        let mut info = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "authRequired": state.password_hash.is_some(),
            "mode": mode,
            "filteredSummaries": state.policy().is_unrestricted(),
            "computerName": state.computer_name
        });
        if let Some(file_name) = &state.vault_file_name {
            info["fileName"] = json!(file_name);
        }
        return json_response(info);
    }
    if request.method == "POST" && request.path == "/v1/auth" {
        return authenticate(&request.body, state, client);
    }
    if !is_authorized(&request, state) {
        return json_error(401, "unauthorized");
    }

    let result = match (request.method.as_str(), request.path.as_str()) {
        ("POST", "/v1/images") => write_route(state, |store| {
            #[derive(Deserialize)]
            #[serde(rename_all = "camelCase")]
            struct InsertRequest {
                image_id: Option<String>,
                metadata_comment_json: String,
                image_type: String,
                image_base64: String,
                thumbnail_base64: String,
                created_at: Option<i64>,
            }
            let body: InsertRequest = serde_json::from_slice(&request.body)
                .map_err(|_| StoreError::InvalidMetadata("insert request"))?;
            let image = base64::engine::general_purpose::STANDARD
                .decode(body.image_base64)
                .map_err(|_| StoreError::InvalidMetadata("image payload"))?;
            let thumbnail = base64::engine::general_purpose::STANDARD
                .decode(body.thumbnail_base64)
                .map_err(|_| StoreError::InvalidMetadata("thumbnail payload"))?;
            let id = store.insert_image(ImageInput {
                id: body.image_id.as_deref(),
                metadata_comment_json: &body.metadata_comment_json,
                image_type: &body.image_type,
                image_bytes: &image,
                thumbnail_bytes: &thumbnail,
                created_at: body.created_at,
            })?;
            Ok(json_response(json!({"imageId": id})))
        }),
        ("POST", "/v1/categories") => write_route(state, |store| {
            #[derive(Deserialize)]
            struct CategoryRequest {
                title: String,
            }
            let body: CategoryRequest = serde_json::from_slice(&request.body)
                .map_err(|_| StoreError::InvalidMetadata("category request"))?;
            Ok(json_response(
                json!({"categoryId": store.add_category(&body.title)?}),
            ))
        }),
        ("DELETE", path) if path.starts_with("/v1/images/") => write_route(state, |store| {
            Ok(json_response(
                json!({"deleted": store.delete_image(path.trim_start_matches("/v1/images/"))?}),
            ))
        }),
        ("DELETE", path) if path.starts_with("/v1/categories/") => write_route(state, |store| {
            Ok(json_response(
                json!({"deleted": store.delete_category(path.trim_start_matches("/v1/categories/"))?}),
            ))
        }),
        ("POST", path) if path.starts_with("/v1/images/") && path.ends_with("/categories/") => {
            write_route(state, |store| {
                let image_id = path
                    .trim_start_matches("/v1/images/")
                    .trim_end_matches("/categories/");
                let category_id = std::str::from_utf8(&request.body)
                    .map_err(|_| StoreError::InvalidMetadata("category id"))?;
                store.assign_image_to_category(image_id, category_id)?;
                Ok(json_response(json!({"assigned": true})))
            })
        }
        ("GET", "/v1/summaries") => with_store(state, |store| {
            let (limit, offset, category) = page_params(&request.query)?;
            // `ids` narrows the page exactly as it does for /v1/thumbnails; ignoring it made
            // id lookups (tag galleries, import dedupe) return an unrelated first page.
            let mut page = match id_list(&request.query) {
                Some(ids) => store.load_thumbnail_summary_by_ids(&ids, limit, offset)?,
                None => store.load_thumbnail_summary(limit, offset, category.as_deref())?,
            };
            let policy = state.policy();
            if !policy.is_unrestricted() {
                page.items
                    .retain(|item| policy.permits_item(&item.id, RemotePermission::Read));
                // We deliberately avoid reporting hidden rows. A later SQL ACL
                // table will make the filtered total/page cursor exact.
                page.total = page.items.len();
                page.next_offset = None;
            }
            cbor_response(&page)
        }),
        ("GET", "/v1/filtered-summaries") => with_store(state, |store| {
            if !state.policy().is_unrestricted() {
                return cbor_response(&json!({ "unsupported": true }));
            }
            let (limit, offset, category) = page_params(&request.query)?;
            let filter = summary_filter(&request.query)?;
            let page = store.load_filtered_thumbnail_summary(
                &filter,
                limit,
                offset,
                category.as_deref(),
            )?;
            cbor_response(&page)
        }),
        ("GET", "/v1/thumbnails") => with_store(state, |store| {
            let (limit, offset, category) = page_params(&request.query)?;
            let mut page = match (id_list(&request.query), category) {
                (Some(ids), _) => store.load_thumbnails_by_ids(&ids, limit, offset)?,
                (None, Some(category)) => {
                    store.load_thumbnails_by_category_id(&category, limit, offset)?
                }
                (None, None) => store.load_thumbnails(limit, offset)?,
            };
            let policy = state.policy();
            if !policy.is_unrestricted() {
                page.items
                    .retain(|item| policy.permits_item(&item.id, RemotePermission::Read));
                page.total = page.items.len();
                page.next_offset = None;
            }
            cbor_response(&page)
        }),
        ("GET", "/v1/categories") => with_store(state, |store| {
            // Category rows currently expose aggregate counts without their
            // member IDs. Until ACL predicates move into SQL, suppress this
            // aggregate under a restrictive item policy rather than leak it.
            if state.policy().is_unrestricted() {
                Ok(json_response(store.load_categories()?))
            } else {
                Ok(json_response(Vec::<CategoryRecord>::new()))
            }
        }),
        ("GET", "/v1/tags") => with_store(state, |store| {
            let mut tags = store.load_tag_summaries()?;
            let policy = state.policy();
            for tag in &mut tags {
                tag.image_ids
                    .retain(|image_id| policy.permits_item(image_id, RemotePermission::Read));
                tag.image_count = tag.image_ids.len() as u32;
            }
            tags.retain(|tag| !tag.image_ids.is_empty());
            Ok(json_response(tags))
        }),
        ("GET", "/v1/captions") => with_store(state, |store| {
            let mut captions = store.load_captions()?;
            let policy = state.policy();
            captions
                .retain(|caption| policy.permits_item(&caption.image_id, RemotePermission::Read));
            Ok(json_response(captions))
        }),
        ("GET", "/v1/changes") => changes_route(state, &request.query),
        _ if request.method == "GET" && request.path.starts_with("/v1/images/") => {
            image_route(&request.path, state)
        }
        _ => Ok(json_error(404, "not_found")),
    };
    match result {
        Ok(response) => response,
        // Client faults get distinct statuses so remote backends can show
        // actionable messages instead of a generic server error.
        Err(StoreError::WriteDenied) => json_error(403, "forbidden"),
        Err(StoreError::InvalidMetadata(_)) => json_error(400, "bad_request"),
        Err(_) => json_error(500, "server_error"),
    }
}

/// Gates mutation routes behind the vault-level write permission, which only
/// takes effect when the host selects the read/write access policy.
fn write_route<T>(
    state: &ServerState,
    action: impl FnOnce(&VaultStore) -> std::result::Result<T, StoreError>,
) -> std::result::Result<T, StoreError> {
    if !state
        .policy()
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
    let since = query.get("since").and_then(|raw| raw.parse::<u64>().ok());
    let timeout_ms = query
        .get("timeoutMs")
        .and_then(|raw| raw.parse::<u64>().ok())
        .unwrap_or(25_000)
        .min(MAX_POLL_MS);
    let changed = match since {
        // No baseline yet: answer immediately so the client can start polling.
        None => false,
        Some(since) => state
            .changes
            .wait_after(since, Duration::from_millis(timeout_ms))
            .is_some(),
    };
    Ok(json_response(json!({
        "changed": changed,
        "cursor": state.changes.current()
    })))
}

fn image_route(path: &str, state: &ServerState) -> std::result::Result<Response, StoreError> {
    let suffix = &path["/v1/images/".len()..];
    let (id, action) = suffix
        .rsplit_once('/')
        .ok_or(StoreError::InvalidMetadata("image route"))?;
    if id.is_empty() || !state.policy().permits_item(id, RemotePermission::Read) {
        return Ok(json_error(404, "not_found"));
    }
    match action {
        "metadata" => with_store(state, |store| {
            let metadata = store.load_image_metadata_json(id)?;
            Ok(match metadata {
                Some(value) => (200, "application/json", value.into_bytes()),
                None => json_error(404, "not_found"),
            })
        }),
        "full" => with_store(state, |store| {
            let (mime, bytes, _) = store.load_full_image_bytes(id)?;
            Ok((200, content_type(&mime), bytes))
        }),
        _ => Ok(json_error(404, "not_found")),
    }
}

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

fn authenticate(body: &[u8], state: &ServerState, client: &str) -> Response {
    #[derive(Deserialize)]
    struct AuthRequest {
        password: Option<String>,
    }
    let submitted = serde_json::from_slice::<AuthRequest>(body)
        .ok()
        .and_then(|value| value.password);
    let allowed = match (&state.password_hash, submitted) {
        (None, _) => true,
        (Some(expected), Some(password)) => {
            bool::from(expected.ct_eq(Sha256::digest(password.as_bytes()).as_slice()))
        }
        _ => false,
    };
    if allowed {
        emit(
            state,
            ServerEvent::Authenticated {
                client: client.to_string(),
            },
        );
        json_response(json!({ "token": state.bearer_token }))
    } else {
        json_error(401, "unauthorized")
    }
}

fn is_authorized(request: &Request, state: &ServerState) -> bool {
    request
        .headers
        .get("authorization")
        .is_some_and(|header| header.strip_prefix("Bearer ") == Some(state.bearer_token.as_str()))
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

fn summary_filter(
    query: &HashMap<String, String>,
) -> std::result::Result<ThumbnailSummaryFilter, StoreError> {
    let sort = match query.get("sort").map(String::as_str).unwrap_or("newest") {
        "newest" => ThumbnailSummarySort::Newest,
        "oldest" => ThumbnailSummarySort::Oldest,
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
    let category_ids = query
        .get("categoryIds")
        .map(|ids| {
            ids.split(',')
                .filter(|id| !id.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    Ok(ThumbnailSummaryFilter {
        min_created_at,
        sort,
        category_mode,
        category_ids,
        caption_type: None,
        caption_text: None,
    })
}

fn cbor_response(value: &impl serde::Serialize) -> std::result::Result<Response, StoreError> {
    serde_cbor::to_vec(value)
        .map(|bytes| (200, "application/cbor", bytes))
        .map_err(|_| StoreError::Internal("cbor encode"))
}

fn json_response(value: impl serde::Serialize) -> Response {
    match serde_json::to_vec(&value) {
        Ok(bytes) => (200, "application/json", bytes),
        Err(_) => json_error(500, "server_error"),
    }
}

fn json_error(status: u16, code: &str) -> Response {
    // Serialization of a plain map cannot fail; keep a static fallback so an
    // allocation failure still yields a well-formed error body.
    (
        status,
        "application/json",
        serde_json::to_vec(&json!({ "error": code }))
            .unwrap_or_else(|_| br#"{"error":"server_error"}"#.to_vec()),
    )
}

fn content_type(mime: &str) -> &'static str {
    match mime {
        "image/png" => "image/png",
        "image/jpeg" => "image/jpeg",
        "image/webp" => "image/webp",
        _ => "application/octet-stream",
    }
}

fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        503 => "Service Unavailable",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)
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
    use std::io::Cursor;
    use tempfile::tempdir;

    #[test]
    fn request_parser_reads_a_body_when_headers_cross_the_read_buffer_boundary() {
        let padding = "a".repeat(4_060);
        let wire = format!(
            "POST /v1/auth?source=test HTTP/1.1\r\nX-Padding: {padding}\r\nContent-Length: 2\r\n\r\n{{}}"
        );

        let request = read_request(&mut Cursor::new(wire)).unwrap();

        assert_eq!(request.body, b"{}");
        assert_eq!(
            request.query.get("source").map(String::as_str),
            Some("test")
        );
    }

    #[test]
    fn request_parser_rejects_conflicting_message_framing() {
        let wire = b"POST /v1/auth HTTP/1.1\r\nContent-Length: 2\r\nContent-Length: 3\r\n\r\n{}";

        let error = read_request(&mut Cursor::new(wire)).err().unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn request_parser_applies_the_limit_to_headers_and_body_together() {
        let wire = format!(
            "POST /v1/auth HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
            MAX_REQUEST_BYTES
        );

        let error = read_request(&mut Cursor::new(wire)).err().unwrap();

        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    }

    #[test]
    fn connection_guard_caps_and_releases_request_slots() {
        let active = Arc::new(AtomicUsize::new(MAX_CONCURRENT_CONNECTIONS - 1));
        let guard = ConnectionGuard::try_acquire(active.clone()).unwrap();

        assert!(ConnectionGuard::try_acquire(active.clone()).is_none());
        drop(guard);

        assert_eq!(
            active.load(Ordering::Acquire),
            MAX_CONCURRENT_CONNECTIONS - 1
        );
    }

    #[test]
    fn policy_is_default_read_only_and_has_a_write_hook() {
        let policy = AccessPolicy::default();
        assert!(policy.permits_item("item", RemotePermission::Read));
        assert!(!policy.permits_item("item", RemotePermission::Write));
    }

    #[test]
    fn write_default_is_unrestricted_for_read_metadata() {
        let policy = AccessPolicy::from_config(&ServerConfig {
            default_access: Some("write".to_string()),
            ..ServerConfig::default()
        })
        .unwrap();
        assert!(policy.is_unrestricted());
    }

    #[test]
    fn starts_on_an_ephemeral_port_and_stops() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let shared = Arc::new(Mutex::new(Some(store)));
        let server = start(
            shared,
            ServerConfig {
                password: Some("gate".to_string()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        assert!(server.info.running);
        assert!(server.info.port.unwrap() > 0);
        assert!(server.info.auth_required);
        assert!(!server.info.lan_enabled);
        assert!(server.info.network_addresses.is_empty());
        server.stop();
    }

    #[test]
    fn dropping_the_server_releases_every_port_immediately() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-ports.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                // LAN on so the discovery responder thread holds real sockets too.
                lan_enabled: true,
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let http_port = server.info.port.unwrap();

        // While the server lives, its ports cannot be rebound. Probe with
        // the same wildcard address the server used: macOS lets a specific
        // IP coexist with a wildcard listener under SO_REUSEADDR, but never
        // two wildcards.
        assert!(
            TcpListener::bind((Ipv4Addr::UNSPECIFIED, http_port)).is_err(),
            "the running server must own its HTTP port"
        );

        // Drop WITHOUT calling stop(): exactly the leak path this test pins.
        drop(server);

        let listener = TcpListener::bind((Ipv4Addr::UNSPECIFIED, http_port))
            .expect("HTTP port must be rebindable right after drop");
        drop(listener);
    }

    #[test]
    fn password_gate_does_not_accept_an_invalid_password() {
        let state = ServerState {
            store: Arc::new(Mutex::new(None)),
            password_hash: Some(Sha256::digest(b"gate").into()),
            bearer_token: "token".to_string(),
            policy: RwLock::new(AccessPolicy::default()),
            changes: ChangeFeed::default(),
            events: None,
            vault_file_name: None,
            computer_name: "test-host".to_string(),
        };
        assert_eq!(
            authenticate(br#"{"password":"wrong"}"#, &state, "127.0.0.1:9").0,
            401
        );
        assert_eq!(
            authenticate(br#"{"password":"gate"}"#, &state, "127.0.0.1:9").0,
            200
        );
    }

    #[test]
    fn info_reports_vault_labels_without_authentication() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-info.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                password: Some("gate".to_string()),
                vault_file_name: Some("archive.naivl".to_string()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let port = server.info.port.unwrap();
        let (status, body) = request(port, "GET /v1/info HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(status, 200);
        let info: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(info["fileName"], "archive.naivl");
        assert_eq!(info["computerName"], computer_name());
        assert_eq!(info["authRequired"], true);
        server.stop();

        // Without a configured file name the field is omitted, not null.
        let connection = Connection::open(dir.path().join("server-info-2.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(Arc::new(Mutex::new(Some(store))), ServerConfig::default()).unwrap();
        let port = server.info.port.unwrap();
        let (_, body) = request(port, "GET /v1/info HTTP/1.1\r\nHost: localhost\r\n\r\n");
        let info: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(info.get("fileName").is_none());
        server.stop();
    }

    #[test]
    fn live_server_requires_a_bearer_token_after_authentication() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-auth.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                password: Some("gate".to_string()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let port = server.info.port.unwrap();
        assert_eq!(
            request(
                port,
                "GET /v1/categories HTTP/1.1\r\nHost: localhost\r\n\r\n"
            )
            .0,
            401
        );
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 19\r\n\r\n{\"password\":\"gate\"}",
        );
        assert_eq!(auth.0, 200);
        let body: serde_json::Value = serde_json::from_slice(&auth.1).unwrap();
        let token = body["token"].as_str().unwrap();
        let categories = request(
            port,
            &format!(
                "GET /v1/categories HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        assert_eq!(categories.0, 200);
        server.stop();
    }

    #[test]
    fn item_acl_hides_unreadable_summary_and_full_image() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-acl.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        store
            .insert_image(crate::metadata::ImageInput {
                id: Some("hidden"),
                metadata_comment_json: r#"{"prompt":"hidden"}"#,
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(1),
            })
            .unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                default_access: Some("none".to_string()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let port = server.info.port.unwrap();
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 0\r\n\r\n",
        );
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let summaries = request(
            port,
            &format!(
                "GET /v1/summaries HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        assert_eq!(summaries.0, 200);
        let page: serde_cbor::Value = serde_cbor::from_slice(&summaries.1).unwrap();
        let serde_cbor::Value::Map(fields) = page else {
            panic!("summary response must be a map")
        };
        let items = fields
            .get(&serde_cbor::Value::Text("items".to_string()))
            .unwrap();
        assert!(matches!(items, serde_cbor::Value::Array(values) if values.is_empty()));
        let filtered = request(
            port,
            &format!(
                "GET /v1/filtered-summaries?limit=10 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        let response: serde_cbor::Value = serde_cbor::from_slice(&filtered.1).unwrap();
        let serde_cbor::Value::Map(fields) = response else {
            panic!("restricted filtered response must be a map")
        };
        assert_eq!(
            fields.get(&serde_cbor::Value::Text("unsupported".into())),
            Some(&serde_cbor::Value::Bool(true))
        );
        for path in ["categories", "tags", "captions"] {
            let response = request(
                port,
                &format!(
                    "GET /v1/{path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            );
            assert_eq!(response.0, 200);
            let rows: Vec<serde_json::Value> = serde_json::from_slice(&response.1).unwrap();
            assert!(rows.is_empty(), "{path} must not leak hidden item data");
        }
        let full = request(
            port,
            &format!(
                "GET /v1/images/hidden/full HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        assert_eq!(full.0, 404);
        server.stop();
    }

    #[test]
    fn remote_insert_roundtrip_works_when_the_policy_grants_writes() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-write.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                default_access: Some("write".to_string()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let port = server.info.port.unwrap();

        // Exactly what RemoteVaultBackend.send: authenticate, then POST a
        // camelCase JSON insert with base64 payloads.
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert_eq!(auth.0, 200);
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();

        let body = r#"{"imageId":"bulk-1","metadataCommentJson":"{\"prompt\":\"test\"}","imageType":"image/png","imageBase64":"aW1hZ2UtYnl0ZXM=","thumbnailBase64":"dGh1bWI=","createdAt":42}"#;
        let response = request(
            port,
            &format!(
                "POST /v1/images HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        assert_eq!(response.0, 200, "insert must succeed under write policy");
        let inserted: serde_json::Value = serde_json::from_slice(&response.1).unwrap();
        assert_eq!(inserted["imageId"], "bulk-1");

        // The inserted image must be readable back through the item routes.
        let full = request(
            port,
            &format!(
                "GET /v1/images/bulk-1/full HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );
        assert_eq!(full.0, 200);
        assert_eq!(&full.1, b"image-bytes");
        server.stop();
    }

    #[test]
    fn filtered_summaries_are_filtered_and_paged_in_the_store() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-filter.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        for (id, created_at) in [("old", 1), ("categorized", 2), ("new", 3)] {
            store
                .insert_image(crate::metadata::ImageInput {
                    id: Some(id),
                    metadata_comment_json: "{}",
                    image_type: "image/png",
                    image_bytes: b"image",
                    thumbnail_bytes: b"thumb",
                    created_at: Some(created_at),
                })
                .unwrap();
        }
        let category = store.add_category("selected").unwrap();
        store
            .assign_image_to_category("categorized", &category)
            .unwrap();
        let server = start(Arc::new(Mutex::new(Some(store))), ServerConfig::default()).unwrap();
        let port = server.info.port.unwrap();
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();

        let page = request(
            port,
            &format!(
                "GET /v1/filtered-summaries?categoryMode=categorized&sort=oldest&limit=1 HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
            ),
        );

        assert_eq!(page.0, 200);
        let page: serde_cbor::Value = serde_cbor::from_slice(&page.1).unwrap();
        let serde_cbor::Value::Map(fields) = page else {
            panic!("filtered response must be a map")
        };
        assert_eq!(
            fields.get(&serde_cbor::Value::Text("total".into())),
            Some(&serde_cbor::Value::Integer(1))
        );
        server.stop();
    }

    #[test]
    fn remote_insert_is_rejected_without_write_access() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-readonly.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig::default(), // defaults to read
        )
        .unwrap();
        let port = server.info.port.unwrap();
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let body = r#"{"imageType":"image/png","imageBase64":"aQ==","thumbnailBase64":"aQ=="}"#;
        let response = request(
            port,
            &format!(
                "POST /v1/images HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        );
        // Denials must be explicit so remote clients can show an actionable
        // message instead of a generic server failure.
        assert_eq!(response.0, 403);
        let body: serde_json::Value = serde_json::from_slice(&response.1).unwrap();
        assert_eq!(body["error"], "forbidden");
        server.stop();
    }

    #[test]
    fn update_access_tightens_a_running_server_without_restarting() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-hot-acl.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        store
            .insert_image(crate::metadata::ImageInput {
                id: Some("pic"),
                metadata_comment_json: r#"{"prompt":"x"}"#,
                image_type: "image/png",
                image_bytes: b"image",
                thumbnail_bytes: b"thumb",
                created_at: Some(1),
            })
            .unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig::default(), // default read access
        )
        .unwrap();
        let port = server.info.port.unwrap();
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert_eq!(auth.0, 200);
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();
        let authorized = |path: &str| {
            request(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
        };
        assert_eq!(authorized("/v1/images/pic/full").0, 200);

        // Tighten to no access; the SAME bearer token must immediately lose
        // reach to items — no restart, so the port stays put too.
        server
            .update_access("none", &[])
            .expect("policy update must apply");
        assert_eq!(authorized("/v1/images/pic/full").0, 404);
        assert_eq!(authorized("/v1/categories").0, 200);

        server.stop();
    }

    #[test]
    fn changes_route_pushes_mutations_to_long_poll_watchers() {
        let dir = tempdir().unwrap();
        let connection = Connection::open(dir.path().join("server-changes.naivl")).unwrap();
        let store = VaultStore::create(connection, LockMode::Open, None).unwrap();
        let server = start(
            Arc::new(Mutex::new(Some(store))),
            ServerConfig {
                default_access: Some("write".into()),
                ..ServerConfig::default()
            },
        )
        .unwrap();
        let port = server.info.port.unwrap();
        let auth = request(
            port,
            "POST /v1/auth HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
        );
        assert_eq!(auth.0, 200);
        let token = serde_json::from_slice::<serde_json::Value>(&auth.1).unwrap()["token"]
            .as_str()
            .unwrap()
            .to_string();

        // Baseline: no `since` answers immediately with the current cursor.
        let authorized = |path: &str| {
            request(
                port,
                &format!(
                    "GET {path} HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\r\n"
                ),
            )
        };
        let baseline = authorized("/v1/changes");
        assert_eq!(baseline.0, 200);
        let baseline_cursor =
            serde_json::from_slice::<serde_json::Value>(&baseline.1).unwrap()["cursor"]
                .as_u64()
                .unwrap();

        // An embedder-side mutation (host app writes bypass HTTP) wakes the
        // parked poll long before its timeout.
        let watcher_port = port;
        let watcher_token = token.clone();
        let since = baseline_cursor;
        let watcher = thread::spawn(move || {
            let started = Instant::now();
            let response = request(
                watcher_port,
                &format!(
                    "GET /v1/changes?since={since}&timeoutMs=10000 HTTP/1.1\r\nHost: localhost\r\n\
                     Authorization: Bearer {watcher_token}\r\n\r\n"
                ),
            );
            (started.elapsed(), response)
        });
        thread::sleep(Duration::from_millis(150));
        server.notify_change();
        let (elapsed, response) = watcher.join().unwrap();
        assert!(
            elapsed < Duration::from_secs(5),
            "poll woke late: {elapsed:?}"
        );
        assert_eq!(response.0, 200);
        let body = serde_json::from_slice::<serde_json::Value>(&response.1).unwrap();
        assert_eq!(body["changed"], json!(true));
        assert!(body["cursor"].as_u64().unwrap() > baseline_cursor);

        // A failed HTTP mutation must not move the cursor.
        let current = authorized("/v1/changes");
        let current_cursor =
            serde_json::from_slice::<serde_json::Value>(&current.1).unwrap()["cursor"]
                .as_u64()
                .unwrap();
        let bad_payload = json!({
            "metadataCommentJson": "{}",
            "imageType": "image/png",
            "imageBase64": "!!!",
            "thumbnailBase64": "dGh1bWI="
        })
        .to_string();
        let bad_insert = request(
            port,
            &format!(
                "POST /v1/images HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{bad_payload}",
                bad_payload.len()
            ),
        );
        assert_eq!(bad_insert.0, 400);
        let unchanged = authorized(&format!("/v1/changes?since={current_cursor}&timeoutMs=200"));
        let body = serde_json::from_slice::<serde_json::Value>(&unchanged.1).unwrap();
        assert_eq!(body["changed"], json!(false));

        let payload = json!({
            "metadataCommentJson": "{}",
            "imageType": "image/png",
            "imageBase64": "aW1hZ2U=",
            "thumbnailBase64": "dGh1bWI="
        })
        .to_string();
        let insert = request(
            port,
            &format!(
                "POST /v1/images HTTP/1.1\r\nHost: localhost\r\nAuthorization: Bearer {token}\r\n\
                 Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{payload}",
                payload.len()
            ),
        );
        assert_eq!(insert.0, 200);
        let after_insert = authorized("/v1/changes?since=0&timeoutMs=200");
        let body = serde_json::from_slice::<serde_json::Value>(&after_insert.1).unwrap();
        assert_eq!(body["changed"], json!(true));

        server.stop();
    }

    fn request(port: u16, request: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).unwrap();
        stream.write_all(request.as_bytes()).unwrap();
        stream.shutdown(std::net::Shutdown::Write).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let header_end = response
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap()
            + 4;
        let status = std::str::from_utf8(&response[..header_end])
            .unwrap()
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse()
            .unwrap();
        (status, response[header_end..].to_vec())
    }
}
