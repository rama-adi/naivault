//! UDP broadcast discovery for LAN vault servers.
//!
//! A vault server started with `lan_enabled: true` binds extra UDP sockets on
//! every free port in the [`DISCOVERY_PORTS`] list and answers a fixed probe
//! datagram with its HTTP port. Clients call `scanLanVaults` instead of typing
//! an address by hand.
//!
//! The reply reveals only what a port scan of the already-open HTTP listener
//! would reveal: that an authenticated naivault server listens at `ip:port`.
//! No vault data ever flows through this channel. Known limitations of this
//! v1 protocol: at most one responder per listed port per host, and networks
//! with client isolation ("AP isolation") drop broadcast packets, so manual
//! entry stays available as a fallback.

use super::server::PROTOCOL_VERSION;
use super::*;
use base64::Engine;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::ErrorKind;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// Fixed UDP ports both sides must agree on, chosen below the usual ephemeral
/// range so ordinary outgoing connections cannot collide with the binder.
/// The first entry is the primary; the rest are backups for hosts where
/// something else already owns an earlier port.
pub(crate) const DISCOVERY_PORTS: [u16; 3] = [47_474, 47_475, 47_476];

const PROBE: &[u8] = b"NAIVAULT-DISCOVER-V1";
const MAX_PACKET_BYTES: usize = 512;
const PROBE_INTERVAL: Duration = Duration::from_millis(250);
const RECV_TICK: Duration = Duration::from_millis(100);
const SCAN_DEFAULT_TIMEOUT_MS: u32 = 2_000;
const SCAN_MIN_TIMEOUT_MS: u32 = 250;
const SCAN_MAX_TIMEOUT_MS: u32 = 15_000;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DiscoveryPayload {
    protocol_version: u32,
    port: u16,
    instance_id: String,
    auth_required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DiscoveredVault {
    pub instance_id: String,
    pub http_port: u16,
    pub auth_required: bool,
    /// Base URLs (`http://ip:port`), one per interface address that answered.
    pub addresses: Vec<String>,
}

/// Spawns one LAN responder thread per discovery port that is still free.
///
/// All responders of one server share a single `instance_id`, so scanners see
/// their replies as one vault even though every listed port answers. Best
/// effort by design: an already-taken port is skipped instead of failing the
/// server. Binding several ports also lets multiple LAN-enabled vault servers
/// on one host stay discoverable at the same time — each takes the next free
/// port while remaining distinguishable by its own id.
pub(crate) fn spawn_responder(
    http_port: u16,
    auth_required: bool,
    shutdown: Arc<AtomicBool>,
) -> Vec<JoinHandle<()>> {
    let mut instance_bytes = [0_u8; 16];
    rand::thread_rng().fill_bytes(&mut instance_bytes);
    let instance_id = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(instance_bytes);
    DISCOVERY_PORTS
        .iter()
        .filter_map(|discovery_port| {
            spawn_responder_on(
                *discovery_port,
                http_port,
                auth_required,
                &instance_id,
                shutdown.clone(),
            )
        })
        .collect()
}

fn spawn_responder_on(
    discovery_port: u16,
    http_port: u16,
    auth_required: bool,
    instance_id: &str,
    shutdown: Arc<AtomicBool>,
) -> Option<JoinHandle<()>> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, discovery_port)).ok()?;
    let _ = socket.set_broadcast(true);
    let _ = socket.set_read_timeout(Some(RECV_TICK));

    let payload = DiscoveryPayload {
        protocol_version: u32::from(PROTOCOL_VERSION),
        port: http_port,
        instance_id: instance_id.to_string(),
        auth_required,
    };
    let response = serde_json::to_vec(&payload).ok()?;

    thread::Builder::new()
        .name("naivault-discovery".to_string())
        .spawn(move || respond_loop(socket, response, shutdown))
        .ok()
}

fn respond_loop(socket: UdpSocket, response: Vec<u8>, shutdown: Arc<AtomicBool>) {
    while !shutdown.load(Ordering::Acquire) {
        let mut packet = [0_u8; MAX_PACKET_BYTES];
        match socket.recv_from(&mut packet) {
            Ok((count, source)) => {
                if packet[..count] == *PROBE {
                    let _ = socket.send_to(&response, source);
                }
            }
            // The read timeout is the tick that re-checks the shutdown flag.
            Err(_) => continue,
        }
    }
}

/// The addresses a scan should probe: loopback plus one directed broadcast
/// address per local network interface, and finally the limited broadcast
/// address as a last resort.
///
/// Probing only `255.255.255.255` is unreliable: Wi-Fi access points drop it
/// routinely, macOS sends it out of exactly one interface, and it never
/// reaches a server on the same machine. Directed subnet broadcasts
/// (`192.168.1.255`-style) are delivered normally on home networks, and the
/// loopback probe keeps same-machine discovery working.
pub(crate) fn discovery_targets() -> Vec<Ipv4Addr> {
    let mut targets = vec![Ipv4Addr::LOCALHOST];
    if let Ok(interfaces) = if_addrs::get_if_addrs() {
        for interface in interfaces {
            let if_addrs::IfAddr::V4(v4) = interface.addr else {
                continue;
            };
            if v4.ip.is_loopback() {
                continue;
            }
            // getifaddrs reports the configured broadcast address; when an
            // interface lacks one (point-to-point links), derive it from the
            // netmask instead.
            let broadcast = v4
                .broadcast
                .unwrap_or_else(|| Ipv4Addr::from(u32::from(v4.ip) | !u32::from(v4.netmask)));
            targets.push(broadcast);
        }
    }
    targets.push(Ipv4Addr::BROADCAST);
    targets.dedup();
    targets
}

/// Probes every `target` and collects replies until `timeout` elapses.
pub(crate) fn scan(
    targets: &[Ipv4Addr],
    ports: &[u16],
    timeout: Duration,
) -> std::result::Result<Vec<DiscoveredVault>, StoreError> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).map_err(StoreError::server)?;
    socket.set_broadcast(true).map_err(StoreError::server)?;
    socket
        .set_read_timeout(Some(RECV_TICK))
        .map_err(StoreError::server)?;

    let deadline = Instant::now() + timeout;
    let mut last_send = Instant::now() - PROBE_INTERVAL;
    let mut found: HashMap<String, DiscoveredVault> = HashMap::new();
    while Instant::now() < deadline {
        if last_send.elapsed() >= PROBE_INTERVAL {
            // UDP and ARP both lose packets; re-probing over the window keeps
            // a single dropped datagram from producing an empty result. Every
            // target gets the probe on every port; unroutable targets simply
            // never answer.
            for target in targets {
                for port in ports {
                    let _ = socket.send_to(PROBE, (*target, *port));
                }
            }
            last_send = Instant::now();
        }
        let mut packet = [0_u8; MAX_PACKET_BYTES];
        match socket.recv_from(&mut packet) {
            Ok((count, source)) => record_response(&mut found, &packet[..count], source),
            Err(error)
                if error.kind() == ErrorKind::WouldBlock || error.kind() == ErrorKind::TimedOut => {
            }
            Err(error) => return Err(StoreError::server(error)),
        }
    }

    let mut results: Vec<DiscoveredVault> = found.into_values().collect();
    results.sort_by(|left, right| left.instance_id.cmp(&right.instance_id));
    Ok(results)
}

fn record_response(
    found: &mut HashMap<String, DiscoveredVault>,
    packet: &[u8],
    source: SocketAddr,
) {
    let Ok(payload) = serde_json::from_slice::<DiscoveryPayload>(packet) else {
        return;
    };
    if payload.protocol_version != u32::from(PROTOCOL_VERSION)
        || payload.port == 0
        || payload.instance_id.is_empty()
        || payload.instance_id.len() > 128
    {
        return;
    }
    let IpAddr::V4(ip) = source.ip() else {
        return;
    };

    let entry = found
        .entry(payload.instance_id.clone())
        .or_insert_with(|| DiscoveredVault {
            instance_id: payload.instance_id,
            http_port: payload.port,
            auth_required: payload.auth_required,
            addresses: Vec::new(),
        });
    let address = format!("http://{ip}:{}", entry.http_port);
    if !entry.addresses.contains(&address) {
        entry.addresses.push(address);
    }
}

/// Broadcast-probes the LAN for running vault servers and waits up to
/// `timeoutMs` (default 2000) for replies. Only servers started with
/// `lanEnabled: true` answer; each result carries every reachable base URL,
/// plus whether the server requires `/v1/auth` before serving data. Probes go
/// to every discovery port on every local subnet broadcast address, so a vault
/// whose primary port is occupied stays findable and multi-subnet hosts stay
/// reachable.
#[napi]
pub fn scan_lan_vaults(timeout_ms: Option<u32>) -> Result<Vec<NativeVaultScanResult>> {
    let timeout = Duration::from_millis(u64::from(
        timeout_ms
            .unwrap_or(SCAN_DEFAULT_TIMEOUT_MS)
            .clamp(SCAN_MIN_TIMEOUT_MS, SCAN_MAX_TIMEOUT_MS),
    ));
    let targets = discovery_targets();
    scan(&targets, &DISCOVERY_PORTS, timeout)
        .map(|vaults| {
            vaults
                .into_iter()
                .map(NativeVaultScanResult::from)
                .collect()
        })
        .map_err(map_store_error)
}

impl From<DiscoveredVault> for NativeVaultScanResult {
    fn from(vault: DiscoveredVault) -> Self {
        Self {
            addresses: vault.addresses,
            port: u32::from(vault.http_port),
            instance_id: vault.instance_id,
            auth_required: vault.auth_required,
            protocol_version: u32::from(PROTOCOL_VERSION),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scan_records_only_valid_matching_responses() {
        let mut found = HashMap::new();
        let source = SocketAddr::from(([192, 168, 1, 50], 40_000));
        let valid = br#"{"protocolVersion":1,"port":8000,"instanceId":"abc","authRequired":true}"#;

        record_response(&mut found, valid, source);
        record_response(
            &mut found,
            valid,
            SocketAddr::from(([192, 168, 1, 51], 40_000)),
        );
        assert_eq!(found.len(), 1);
        let vault = found.get("abc").unwrap();
        assert_eq!(vault.http_port, 8000);
        assert!(vault.auth_required);
        assert_eq!(vault.addresses.len(), 2);

        // Duplicate replies for the same interface must not add entries.
        record_response(&mut found, valid, source);
        assert_eq!(found.get("abc").unwrap().addresses.len(), 2);

        let wrong_version =
            br#"{"protocolVersion":99,"port":8000,"instanceId":"def","authRequired":false}"#;
        record_response(&mut found, wrong_version, source);
        let zero_port =
            br#"{"protocolVersion":1,"port":0,"instanceId":"ghi","authRequired":false}"#;
        record_response(&mut found, zero_port, source);
        let empty_instance =
            br#"{"protocolVersion":1,"port":8000,"instanceId":"","authRequired":false}"#;
        record_response(&mut found, empty_instance, source);
        record_response(&mut found, b"not json at all", source);
        assert_eq!(found.len(), 1, "invalid payloads must be ignored");
    }

    #[test]
    fn scan_discovers_a_running_responder_over_unicast() {
        // Grab a free UDP port, release it, then run the responder there so
        // parallel test runs never fight over the fixed well-known port.
        let discovery_port = free_udp_port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let join = spawn_responder_on(discovery_port, 48_311, true, "instance-1", shutdown.clone())
            .expect("responder must bind a free ephemeral port");

        let mut discovered = None;
        for _ in 0..25 {
            let hits = scan(
                &[Ipv4Addr::LOCALHOST],
                &[discovery_port],
                Duration::from_millis(150),
            )
            .expect("scan must not fail");
            if let Some(first) = hits.into_iter().next() {
                discovered = Some(first);
                break;
            }
        }
        let vault = discovered.expect("responder must answer probes");

        assert_eq!(vault.http_port, 48_311);
        assert!(vault.auth_required);
        assert_eq!(vault.instance_id, "instance-1");
        assert_eq!(vault.addresses.len(), 1);
        assert!(
            vault.addresses[0].starts_with("http://127.0.0.1:"),
            "the reply's source address must appear as a reachable URL"
        );

        shutdown.store(true, Ordering::Release);
        join.join().unwrap();
    }

    #[test]
    fn replies_from_backup_ports_collapse_into_one_entry() {
        // Regression test: one server answers on every discovery port with the
        // SAME instance id, and a scan must report it once — not once per port.
        let primary = free_udp_port();
        let backup = free_udp_port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let first =
            spawn_responder_on(primary, 48_311, false, "shared-id", shutdown.clone()).unwrap();
        let second =
            spawn_responder_on(backup, 48_311, false, "shared-id", shutdown.clone()).unwrap();

        let mut found = Vec::new();
        for _ in 0..25 {
            found = scan(
                &[Ipv4Addr::LOCALHOST],
                &[primary, backup],
                Duration::from_millis(150),
            )
            .expect("scan must not fail");
            if !found.is_empty() {
                break;
            }
        }
        assert_eq!(found.len(), 1, "one vault must appear exactly once");
        assert_eq!(found[0].addresses.len(), 1);

        shutdown.store(true, Ordering::Release);
        first.join().unwrap();
        second.join().unwrap();
    }

    #[test]
    fn scan_probes_backup_ports_and_finds_every_responder() {
        // Two distinct vault servers on one host: each takes a different free
        // discovery port and keeps its own instance id. A single scan must
        // find both, exactly once.
        let primary = free_udp_port();
        let backup = free_udp_port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let first = spawn_responder_on(primary, 48_311, false, "vault-a", shutdown.clone())
            .expect("first responder must bind");
        let second = spawn_responder_on(backup, 48_312, true, "vault-b", shutdown.clone())
            .expect("second responder must bind");

        let mut found = Vec::new();
        for _ in 0..25 {
            found = scan(
                &[Ipv4Addr::LOCALHOST],
                &[primary, backup],
                Duration::from_millis(150),
            )
            .expect("scan must not fail");
            if found.len() == 2 {
                break;
            }
        }
        assert_eq!(found.len(), 2, "both responders must be discovered");

        let http_ports = {
            let mut ports: Vec<u16> = found.iter().map(|vault| vault.http_port).collect();
            ports.sort_unstable();
            ports
        };
        assert_eq!(http_ports, vec![48_311, 48_312]);
        let instance_ids: Vec<&str> = found
            .iter()
            .map(|vault| vault.instance_id.as_str())
            .collect();
        assert_eq!(instance_ids, vec!["vault-a", "vault-b"]);

        shutdown.store(true, Ordering::Release);
        first.join().unwrap();
        second.join().unwrap();
    }

    #[test]
    fn scan_fans_out_to_every_target_and_survives_dead_ones() {
        // A responder reachable on loopback must still be found when the same
        // scan also probes an address that goes nowhere: real scans mix
        // reachable subnet broadcasts with unroutable interfaces, and one dead
        // target must never poison the others.
        let discovery_port = free_udp_port();
        let shutdown = Arc::new(AtomicBool::new(false));
        let join = spawn_responder_on(discovery_port, 48_311, false, "fan-out", shutdown.clone())
            .expect("responder must bind");

        let mut found = Vec::new();
        for _ in 0..25 {
            found = scan(
                // 240.0.0.1 is reserved and unreachable in test environments.
                &[Ipv4Addr::LOCALHOST, Ipv4Addr::new(240, 0, 0, 1)],
                &[discovery_port],
                Duration::from_millis(150),
            )
            .expect("scan must not fail");
            if !found.is_empty() {
                break;
            }
        }
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].instance_id, "fan-out");

        shutdown.store(true, Ordering::Release);
        join.join().unwrap();
    }

    #[test]
    fn discovery_targets_start_and_end_with_the_reliable_defaults() {
        let targets = discovery_targets();
        assert_eq!(
            targets.first(),
            Some(&Ipv4Addr::LOCALHOST),
            "same-machine servers must stay discoverable"
        );
        assert_eq!(
            targets.last(),
            Some(&Ipv4Addr::BROADCAST),
            "limited broadcast stays the last-resort probe"
        );
        let mut sorted = targets.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(targets.len(), sorted.len(), "targets must be unique");
    }

    fn free_udp_port() -> u16 {
        let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        socket.local_addr().unwrap().port()
    }
}
