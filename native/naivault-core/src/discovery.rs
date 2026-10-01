//! mDNS (Bonjour/Avahi) advertisement for LAN vault servers.
//!
//! A vault server started with `lan_enabled: true` registers a
//! `_naivault._tcp.local.` service whose SRV record carries the HTTP port and
//! whose TXT record carries the instance id, protocol version, computer name,
//! vault file name, and whether the vault is password protected. Clients
//! browse the service type instead of typing an address by hand, so no port
//! has to be agreed on in advance: whatever port the OS handed the server
//! travels inside the announcement.
//!
//! The announcement reveals only what a connection to the already-open HTTP
//! listener would reveal: that an authenticated naivault server listens at
//! `ip:port`, plus labels (computer name, file name) a caller could read off
//! the host anyway. No vault data ever flows through this channel. Known
//! limitation inherited from v1: networks with client isolation ("AP
//! isolation") drop multicast packets, so manual entry stays available as a
//! fallback.

use crate::server::PROTOCOL_VERSION;
use mdns_sd::{RecvTimeoutError, ResolvedService, ServiceDaemon, ServiceEvent, ServiceInfo};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::error::StoreError;

/// The DNS-SD service type every naivault LAN server registers.
const SERVICE_TYPE: &str = "_naivault._tcp.local.";

const RECV_TICK: Duration = Duration::from_millis(100);
const SCAN_MIN_TIMEOUT_MS: u32 = 250;
const SCAN_MAX_TIMEOUT_MS: u32 = 15_000;

// ServiceDaemon is a handle: dropping it does not stop its background thread.
// Own shutdown here so early returns also release sockets and advertisements.
struct DiscoveryDaemon(ServiceDaemon);

impl Drop for DiscoveryDaemon {
    fn drop(&mut self) {
        if let Ok(status) = self.0.shutdown() {
            let _ = status.recv_timeout(Duration::from_secs(1));
        }
    }
}

fn instance_name(computer_name: &str, file_name: Option<&str>, suffix: &str) -> String {
    let mut label = match file_name {
        Some(file) => format!("{computer_name} - {file}"),
        None => computer_name.to_string(),
    };
    let suffix = format!(" [{suffix}]");
    // DNS labels are limited to 63 bytes, including the unique suffix. Keep
    // full human-readable names in TXT records even when the label is shortened.
    let mut end = label.len().min(63 - suffix.len());
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    label.truncate(end);
    label.push_str(&suffix);
    label
}

/// TXT keys shared by advertiser and scanner. Unknown keys are ignored so the
/// protocol can grow without a version bump.
mod txt {
    pub const PROTOCOL_VERSION: &str = "v";
    pub const INSTANCE_ID: &str = "id";
    pub const AUTH_REQUIRED: &str = "auth";
    pub const COMPUTER_NAME: &str = "computer";
    pub const FILE_NAME: &str = "file";
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredVault {
    pub instance_id: String,
    pub http_port: u16,
    pub auth_required: bool,
    /// Advertised host label, e.g. `Ramas-MacBook`.
    pub computer_name: String,
    /// Vault file name as served, e.g. `archive.naivl`.
    pub file_name: Option<String>,
    /// Base URLs (`http://ip:port`), one per interface address that resolved.
    pub addresses: Vec<String>,
}

/// What [`announce`] leaves running for one LAN-visible server.
pub(crate) struct Announcement {
    /// Threads to join on shutdown (the responder loop).
    pub join: Option<JoinHandle<()>>,
    /// The exact mDNS instance name other devices see, e.g.
    /// `Ramas-MacBook - archive.naivl [a1b2c3]`. Hosts show it as the
    /// "discoverable as" label so users can match dashboard against scanner.
    pub advertised_as: String,
}

/// Registers the mDNS service on a background thread until `shutdown` is set.
///
/// Best effort by design: if the daemon cannot start or the network refuses
/// us, the announcement stays empty-ish but the server keeps running — it is
/// simply undiscoverable while manual entry still works. One registration
/// covers every interface because the stack answers per-address.
/// `instance_id` is the server run's id, the same one `/v1/info` reports
/// and the SPAKE2 server identity is built from.
pub(crate) fn announce(
    http_port: u16,
    auth_required: bool,
    file_name: Option<&str>,
    instance_id: &str,
    shutdown: Arc<AtomicBool>,
) -> Announcement {
    let instance_id = instance_id.to_string();
    let computer_name = computer_name();
    let file_name = file_name.map(str::to_string);

    // Instance names must be unique network-wide. Two vaults on one machine
    // would otherwise fight over one record, so a short id suffix disambiguates
    // while the human-readable part stays in front for other DNS-SD browsers.
    let suffix: String = instance_id.chars().take(6).collect();
    let advertised_as = instance_name(&computer_name, file_name.as_deref(), &suffix);

    let join = thread::Builder::new()
        .name("naivault-discovery".to_string())
        .spawn({
            let advertised_as = advertised_as.clone();
            move || {
                respond_loop(
                    http_port,
                    auth_required,
                    file_name.as_deref(),
                    &instance_id,
                    &computer_name,
                    &advertised_as,
                    shutdown,
                )
            }
        });

    Announcement {
        join: join.ok(),
        advertised_as,
    }
}

fn respond_loop(
    http_port: u16,
    auth_required: bool,
    file_name: Option<&str>,
    instance_id: &str,
    computer_name: &str,
    fullname: &str,
    shutdown: Arc<AtomicBool>,
) {
    let Ok(daemon) = ServiceDaemon::new() else {
        return;
    };
    let daemon = DiscoveryDaemon(daemon);

    // The SRV target only needs to be unique; clients connect to the A/AAAA
    // addresses carried in the answer, never to this literal hostname.
    let suffix: String = instance_id.chars().take(6).collect();
    let host_name = format!("naivault-{suffix}.local.");

    let properties: HashMap<String, String> = HashMap::from([
        (
            txt::PROTOCOL_VERSION.to_string(),
            u32::from(PROTOCOL_VERSION).to_string(),
        ),
        (txt::INSTANCE_ID.to_string(), instance_id.to_string()),
        (
            txt::AUTH_REQUIRED.to_string(),
            u8::from(auth_required).to_string(),
        ),
        (txt::COMPUTER_NAME.to_string(), computer_name.to_string()),
        (
            txt::FILE_NAME.to_string(),
            file_name.unwrap_or_default().to_string(),
        ),
    ]);

    // An empty IP plus addr_auto lets the stack announce every local interface,
    // which mirrors how v1 answered once per subnet broadcast address.
    let info = ServiceInfo::new(
        SERVICE_TYPE,
        fullname,
        &host_name,
        "",
        http_port,
        properties,
    )
    .map(ServiceInfo::enable_addr_auto);

    match info.and_then(|info| daemon.0.register(info)) {
        Ok(()) => {}
        // Best effort: stay silent rather than fail the server.
        Err(error) => {
            #[cfg(test)]
            eprintln!("mdns register failed: {error}");
            #[cfg(not(test))]
            {
                let _ = error;
            }
            return;
        }
    }

    while !shutdown.load(Ordering::Acquire) {
        thread::sleep(RECV_TICK);
    }
}

/// The host name announced over mDNS and reported by `/v1/info`.
pub(crate) fn computer_name() -> String {
    match hostname::get() {
        Ok(name) => {
            let name = name.to_string_lossy().trim().to_string();
            if name.is_empty() {
                "Unknown computer".to_string()
            } else {
                name
            }
        }
        Err(_) => "Unknown computer".to_string(),
    }
}

/// Browses `_naivault._tcp` for up to `timeout` and collects announcements.
pub(crate) fn scan(timeout: Duration) -> Result<Vec<DiscoveredVault>, StoreError> {
    let daemon = DiscoveryDaemon(
        ServiceDaemon::new().map_err(|error| StoreError::Server(error.to_string()))?,
    );
    let receiver = daemon
        .0
        .browse(SERVICE_TYPE)
        .map_err(|error| StoreError::Server(error.to_string()))?;

    let deadline = Instant::now() + timeout;
    let mut found: HashMap<String, DiscoveredVault> = HashMap::new();
    while Instant::now() < deadline {
        match receiver.recv_timeout(RECV_TICK) {
            Ok(ServiceEvent::ServiceResolved(info)) => record_response(&mut found, &info),
            Ok(_) => {}
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    let mut results: Vec<DiscoveredVault> = found.into_values().collect();
    results.sort_by(|left, right| left.instance_id.cmp(&right.instance_id));
    Ok(results)
}

fn record_response(found: &mut HashMap<String, DiscoveredVault>, info: &ResolvedService) {
    let instance_id = match info.txt_properties.get_property_val_str(txt::INSTANCE_ID) {
        Some(instance_id) if !instance_id.is_empty() && instance_id.len() <= 128 => instance_id,
        _ => return,
    };
    if info
        .txt_properties
        .get_property_val_str(txt::PROTOCOL_VERSION)
        .and_then(|version| version.parse::<u8>().ok())
        != Some(PROTOCOL_VERSION)
        || !info
            .addresses
            .iter()
            .any(|address| address.to_ip_addr().is_ipv4())
    {
        return;
    }

    let entry = found
        .entry(instance_id.to_string())
        .or_insert_with(|| DiscoveredVault {
            instance_id: instance_id.to_string(),
            http_port: info.port,
            auth_required: info.txt_properties.get_property_val_str(txt::AUTH_REQUIRED)
                == Some("1"),
            computer_name: info
                .txt_properties
                .get_property_val_str(txt::COMPUTER_NAME)
                .filter(|name| !name.is_empty())
                .unwrap_or("Unknown computer")
                .to_string(),
            file_name: info
                .txt_properties
                .get_property_val_str(txt::FILE_NAME)
                .filter(|file| !file.is_empty())
                .map(str::to_string),
            addresses: Vec::new(),
        });
    for scoped in &info.addresses {
        let ip @ IpAddr::V4(_) = scoped.to_ip_addr() else {
            continue;
        };
        let address = format!("http://{ip}:{}", entry.http_port);
        if !entry.addresses.contains(&address) {
            entry.addresses.push(address);
        }
    }
}

/// Clamps a caller-supplied timeout into the protocol's sane range.
pub fn scan_timeout(timeout: Duration) -> Duration {
    timeout.clamp(
        Duration::from_millis(u64::from(SCAN_MIN_TIMEOUT_MS)),
        Duration::from_millis(u64::from(SCAN_MAX_TIMEOUT_MS)),
    )
}

pub fn scan_lan_vaults(timeout: Duration) -> Result<Vec<DiscoveredVault>, StoreError> {
    scan(scan_timeout(timeout))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::net::Ipv4Addr;

    #[test]
    fn instance_labels_fit_dns_limits_without_splitting_unicode_or_losing_suffix() {
        for name in ["long-name".repeat(20), "写真".repeat(30)] {
            let label = instance_name(&name, Some("archive.naivl"), "abc123");
            assert!(label.len() <= 63);
            assert!(label.ends_with(" [abc123]"));
        }
        assert_eq!(
            instance_name("host", Some("vault.naivl"), "abc123"),
            "host - vault.naivl [abc123]"
        );
    }

    #[test]
    fn dropping_discovery_owner_stops_daemon_even_with_another_handle() {
        let daemon = ServiceDaemon::new().unwrap();
        let observer = daemon.clone();
        drop(DiscoveryDaemon(daemon));
        assert_eq!(
            observer
                .status()
                .unwrap()
                .recv_timeout(Duration::from_secs(1))
                .unwrap(),
            mdns_sd::DaemonStatus::Shutdown
        );
    }

    #[test]
    fn ipv6_only_responses_do_not_create_unusable_results() {
        let mut info = resolved_service(Some("abc"), None, 8000, "0", "", Ipv4Addr::LOCALHOST);
        info.addresses = ServiceInfo::new(SERVICE_TYPE, "ipv6", "host.local.", "::1", 8000, None)
            .unwrap()
            .as_resolved_service()
            .addresses;
        let mut found = HashMap::new();
        record_response(&mut found, &info);
        assert!(found.is_empty());
    }

    fn resolved_service(
        instance_id: Option<&str>,
        protocol_version: Option<u32>,
        port: u16,
        auth: &str,
        file: &str,
        ip: Ipv4Addr,
    ) -> ResolvedService {
        let properties = HashMap::from([
            (
                txt::PROTOCOL_VERSION.to_string(),
                protocol_version
                    .unwrap_or(u32::from(PROTOCOL_VERSION))
                    .to_string(),
            ),
            (
                txt::INSTANCE_ID.to_string(),
                instance_id.unwrap_or("").to_string(),
            ),
            (txt::AUTH_REQUIRED.to_string(), auth.to_string()),
            (txt::COMPUTER_NAME.to_string(), "test-host".to_string()),
            (txt::FILE_NAME.to_string(), file.to_string()),
        ]);
        // ResolvedService is non-exhaustive, so build it through the public
        // constructor the same way the daemon resolves real announcements.
        ServiceInfo::new(
            SERVICE_TYPE,
            "test-instance",
            "test-host",
            ip.to_string(),
            port,
            properties,
        )
        .unwrap()
        .as_resolved_service()
    }

    #[test]
    fn records_only_valid_matching_responses() {
        let mut found = HashMap::new();

        record_response(
            &mut found,
            &resolved_service(
                Some("abc"),
                None,
                8000,
                "1",
                "archive.naivl",
                Ipv4Addr::new(192, 168, 1, 50),
            ),
        );
        // A second interface answering for the same instance must merge into
        // one entry instead of duplicating it.
        record_response(
            &mut found,
            &resolved_service(
                Some("abc"),
                None,
                8000,
                "1",
                "archive.naivl",
                Ipv4Addr::new(192, 168, 1, 51),
            ),
        );
        assert_eq!(found.len(), 1);
        let vault = found.get("abc").unwrap();
        assert_eq!(vault.http_port, 8000);
        assert!(vault.auth_required);
        assert_eq!(vault.computer_name, "test-host");
        assert_eq!(vault.file_name.as_deref(), Some("archive.naivl"));
        assert_eq!(vault.addresses.len(), 2);

        // Duplicate replies for the same interface must not add entries.
        record_response(
            &mut found,
            &resolved_service(
                Some("abc"),
                None,
                8000,
                "1",
                "archive.naivl",
                Ipv4Addr::new(192, 168, 1, 50),
            ),
        );
        assert_eq!(found.get("abc").unwrap().addresses.len(), 2);

        // Missing instance id or wrong protocol version must be ignored.
        record_response(
            &mut found,
            &resolved_service(None, None, 8000, "0", "", Ipv4Addr::new(192, 168, 1, 52)),
        );
        record_response(
            &mut found,
            &resolved_service(
                Some("def"),
                Some(99),
                8000,
                "0",
                "",
                Ipv4Addr::new(192, 168, 1, 53),
            ),
        );
        assert_eq!(found.len(), 1, "invalid announcements must be ignored");
    }

    #[test]
    fn scan_discovers_a_running_responder_over_loopback() {
        let shutdown = Arc::new(AtomicBool::new(false));
        let announcement = announce(
            48_311,
            true,
            Some("loopback.naivl"),
            "instance-loopback",
            shutdown.clone(),
        );
        assert!(announcement.join.is_some(), "responder thread must spawn");
        assert!(
            announcement.advertised_as.contains("loopback.naivl"),
            "the label must carry the vault file name"
        );

        let mut discovered = Vec::new();
        for _ in 0..30 {
            discovered = scan(Duration::from_millis(400)).expect("scan must not fail");
            if discovered
                .iter()
                .any(|vault| vault.file_name.as_deref() == Some("loopback.naivl"))
            {
                break;
            }
        }
        shutdown.store(true, Ordering::Release);
        announcement.join.unwrap().join().unwrap();
        assert!(!discovered.is_empty(), "responder must answer probes");

        let vault = discovered
            .iter()
            .find(|vault| vault.file_name.as_deref() == Some("loopback.naivl"))
            .expect("our responder must be among the results");
        assert_eq!(vault.http_port, 48_311);
        assert!(vault.auth_required);
        assert!(!vault.computer_name.is_empty());
        assert!(!vault.addresses.is_empty());
    }

    #[test]
    fn long_vault_name_is_discovered_on_repeated_scans() {
        let file = format!("{}.naivl", "写真".repeat(20));
        let shutdown = Arc::new(AtomicBool::new(false));
        let announcement = announce(
            48_313,
            false,
            Some(&file),
            "instance-long-name",
            shutdown.clone(),
        );
        let scans: Vec<_> = (0..3).map(|_| scan(Duration::from_secs(2))).collect();
        shutdown.store(true, Ordering::Release);
        announcement.join.unwrap().join().unwrap();
        for results in scans {
            assert!(
                results
                    .unwrap()
                    .iter()
                    .any(|vault| vault.file_name.as_deref() == Some(&file))
            );
        }
    }

    #[test]
    fn two_responders_are_both_discoverable_and_distinct() {
        let shutdown = Arc::new(AtomicBool::new(false));
        // Two registrations with distinct instance ids (the real multi-vault
        // case); a single scan must see both exactly once each.
        let first = announce(
            48_311,
            false,
            Some("a.naivl"),
            "instance-a",
            shutdown.clone(),
        );
        let second = announce(
            48_312,
            true,
            Some("b.naivl"),
            "instance-b",
            shutdown.clone(),
        );

        let mut found = Vec::new();
        for _ in 0..30 {
            found = scan(Duration::from_millis(400)).expect("scan must not fail");
            let files: HashSet<&str> = found
                .iter()
                .filter_map(|v| v.file_name.as_deref())
                .collect();
            if files.contains("a.naivl") && files.contains("b.naivl") {
                break;
            }
        }
        let by_file: HashMap<&str, u16> = found
            .iter()
            .filter_map(|v| v.file_name.as_deref().map(|f| (f, v.http_port)))
            .collect();
        assert_eq!(by_file.get("a.naivl"), Some(&48_311));
        assert_eq!(by_file.get("b.naivl"), Some(&48_312));

        shutdown.store(true, Ordering::Release);
        for join in first.join.into_iter().chain(second.join) {
            join.join().unwrap();
        }
    }

    #[test]
    fn timeout_clamping_matches_the_documented_range() {
        assert_eq!(
            scan_timeout(Duration::from_millis(10)),
            Duration::from_millis(250)
        );
        assert_eq!(
            scan_timeout(Duration::from_millis(5_000)),
            Duration::from_millis(5_000)
        );
        assert_eq!(
            scan_timeout(Duration::from_secs(60)),
            Duration::from_millis(15_000)
        );
    }
}
