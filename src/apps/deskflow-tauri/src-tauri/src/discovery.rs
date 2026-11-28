//! DNS-SD announcements for the running server and bounded LAN searches for the client.

use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV6};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mdns_sd::{IfKind, ResolvedService, ScopedIp, ServiceDaemon, ServiceEvent, ServiceInfo};
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio::task::JoinSet;
use tokio::time::{self, Instant};

use crate::engine::{Hub, ProcessStatus};
use crate::settings::{self, CoreMode, Overview};

const SERVICE: &str = "_deskflow._tcp.local.";
const BROWSE_TIME: Duration = Duration::from_secs(4);
const PROBE_TIME: Duration = Duration::from_millis(900);
const RESULTS_LIFETIME: Duration = Duration::from_secs(60);
const MAX_HOSTS: usize = 32;
const MAX_ADDRESSES: usize = 8;

#[derive(Clone)]
struct Host {
    id: String,
    name: String,
    tls_enabled: bool,
    addresses: Vec<SocketAddr>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HostView {
    id: String,
    name: String,
    address: String,
    tls_enabled: bool,
    reachable: bool,
}

pub struct Discovery {
    daemon: Result<ServiceDaemon, String>,
    instance: String,
    results: Mutex<Option<(Instant, BTreeMap<String, Host>)>>,
}

impl Discovery {
    pub fn new() -> Arc<Self> {
        let started = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Arc::new(Self {
            daemon: ServiceDaemon::new().map_err(|error| error.to_string()),
            instance: format!("deskflow-{:x}-{:x}", started.as_nanos(), std::process::id()),
            results: Mutex::default(),
        })
    }

    pub async fn advertise(self: Arc<Self>, hub: Arc<Hub>) {
        let Ok(daemon) = &self.daemon else { return };
        let mut interval = time::interval(Duration::from_secs(2));
        interval.set_missed_tick_behavior(time::MissedTickBehavior::Skip);
        let mut announced = None;
        let fullname = format!("{}.{SERVICE}", self.instance);
        loop {
            interval.tick().await;
            let state = hub.snapshot();
            let ready = state.process == ProcessStatus::Running
                && matches!(state.connection.as_deref(), Some("Listening" | "Connected"));
            let wanted = ready
                .then(settings::read_overview)
                .and_then(Result::ok)
                .filter(|ov| ov.core_mode == CoreMode::Server)
                .and_then(Announcement::from_overview);
            if wanted == announced {
                continue;
            }

            if let Some(wanted) = wanted {
                if wanted
                    .service_info(&self.instance)
                    .and_then(|info| daemon.register(info))
                    .is_ok()
                {
                    announced = Some(wanted);
                }
            } else if daemon.unregister(&fullname).is_ok() {
                announced = None;
            }
        }
    }

    pub async fn search(&self) -> Result<Vec<HostView>, String> {
        let daemon = self.daemon.as_ref().map_err(String::clone)?;
        let mut last_search = self.results.lock().await;
        *last_search = None;
        let mut hosts = BTreeMap::new();
        let events = daemon.browse(SERVICE).map_err(|error| error.to_string())?;
        let deadline = Instant::now() + BROWSE_TIME;
        let own = format!("{}.{SERVICE}", self.instance);
        while let Ok(Ok(event)) = time::timeout_at(deadline, events.recv_async()).await {
            match event {
                ServiceEvent::ServiceResolved(service) => {
                    let id = service.get_fullname().to_ascii_lowercase();
                    if id != own
                        && (hosts.len() < MAX_HOSTS || hosts.contains_key(&id))
                        && let Some(host) = Host::from_service(id, &service)
                    {
                        hosts.insert(host.id.clone(), host);
                    }
                }
                ServiceEvent::ServiceRemoved(_, id) => {
                    hosts.remove(&id.to_ascii_lowercase());
                }
                _ => {}
            }
        }
        daemon
            .stop_browse(SERVICE)
            .map_err(|error| error.to_string())?;

        let mut checks = JoinSet::new();
        for host in hosts.values().cloned() {
            checks.spawn(async move {
                let reachable = reachable_addresses(&host.addresses).await;
                HostView {
                    id: host.id,
                    name: host.name,
                    address: reachable.first().unwrap_or(&host.addresses[0]).to_string(),
                    tls_enabled: host.tls_enabled,
                    reachable: !reachable.is_empty(),
                }
            });
        }
        let mut results = Vec::new();
        while let Some(Ok(host)) = checks.join_next().await {
            results.push(host);
        }
        results.sort_by(|a, b| {
            b.reachable
                .cmp(&a.reachable)
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
                .then_with(|| a.address.cmp(&b.address))
        });
        *last_search = Some((Instant::now(), hosts));
        Ok(results)
    }

    pub async fn connection_addresses(
        &self,
        id: &str,
        tls_enabled: bool,
    ) -> Result<String, &'static str> {
        let host = self
            .results
            .lock()
            .await
            .as_ref()
            .filter(|(searched_at, _)| searched_at.elapsed() < RESULTS_LIFETIME)
            .and_then(|(_, hosts)| hosts.get(id))
            .cloned()
            .ok_or("error.discovery.expired")?;
        if host.tls_enabled != tls_enabled {
            return Err("error.discovery.tlsMismatch");
        }
        let addresses = reachable_addresses(&host.addresses).await;
        if addresses.is_empty() {
            return Err("error.discovery.unreachable");
        }
        // The core already supports a list of addresses for the same server and
        // tries the next one when connecting to the first one fails.
        Ok(addresses
            .iter()
            .map(SocketAddr::to_string)
            .collect::<Vec<_>>()
            .join(","))
    }
}

#[derive(PartialEq, Eq)]
struct Announcement {
    name: String,
    ip: IpAddr,
    port: u16,
    tls_enabled: bool,
}

impl Announcement {
    fn from_overview(ov: Overview) -> Option<Self> {
        let (ip, port) = if ov.interface.is_empty() {
            // NetworkAddress(port) in the core listens on the IPv4 wildcard.
            (Ipv4Addr::UNSPECIFIED.into(), ov.port)
        } else if let Ok(address) = ov.interface.parse::<SocketAddr>() {
            (address.ip(), address.port())
        } else if let Ok(ip) = ov.interface.parse::<IpAddr>() {
            (ip, ov.port)
        } else {
            let (ip, _) = ov.interface.split_once('%')?;
            (ip.parse().ok()?, ov.port)
        };
        if ip.is_loopback() || port == 0 {
            return None;
        }
        Some(Self {
            name: ov.computer_name,
            ip,
            port,
            tls_enabled: ov.tls_enabled,
        })
    }

    fn service_info(&self, instance: &str) -> mdns_sd::Result<ServiceInfo> {
        let tls = if self.tls_enabled { "1" } else { "0" };
        let properties = [("name", self.name.as_str()), ("tls", tls)];
        let hostname = format!("{instance}.local.");
        let info = if self.ip.is_unspecified() {
            let mut info =
                ServiceInfo::new(SERVICE, instance, &hostname, "", self.port, &properties[..])?
                    .enable_addr_auto();
            info.set_interfaces(vec![if self.ip.is_ipv4() {
                IfKind::IPv4
            } else {
                IfKind::IPv6
            }]);
            info
        } else {
            ServiceInfo::new(
                SERVICE,
                instance,
                &hostname,
                self.ip,
                self.port,
                &properties[..],
            )?
        };
        Ok(info)
    }
}

impl Host {
    fn from_service(id: String, service: &ResolvedService) -> Option<Self> {
        let name = service.get_property_val_str("name")?.trim();
        let tls_enabled = match service.get_property_val_str("tls")? {
            "1" => true,
            "0" => false,
            _ => return None,
        };
        if name.is_empty() || name.chars().any(char::is_control) || service.get_port() == 0 {
            return None;
        }
        let mut addresses = service
            .get_addresses()
            .iter()
            .filter_map(|address| endpoint(address, service.get_port()))
            .collect::<Vec<_>>();
        addresses.sort_unstable();
        addresses.dedup();
        addresses.truncate(MAX_ADDRESSES);
        (!addresses.is_empty()).then(|| Self {
            id,
            name: name.to_owned(),
            tls_enabled,
            addresses,
        })
    }
}

fn endpoint(address: &ScopedIp, port: u16) -> Option<SocketAddr> {
    let ip = address.to_ip_addr();
    if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip == Ipv4Addr::BROADCAST {
        return None;
    }
    if let ScopedIp::V6(address) = address
        && address.addr().is_unicast_link_local()
    {
        let scope = address.scope_id().index;
        return (scope != 0).then(|| SocketAddrV6::new(*address.addr(), port, 0, scope).into());
    }
    Some(SocketAddr::new(ip, port))
}

async fn reachable_addresses(addresses: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut checks = JoinSet::new();
    for &address in addresses {
        checks.spawn(async move {
            matches!(
                time::timeout(PROBE_TIME, TcpStream::connect(address)).await,
                Ok(Ok(_))
            )
            .then_some(address)
        });
    }
    let mut reachable = Vec::new();
    while let Some(result) = checks.join_next().await {
        if let Ok(Some(address)) = result {
            reachable.push(address);
        }
    }
    reachable.sort_unstable();
    reachable
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn keeps_only_reachable_addresses_and_preserves_the_announced_port() {
        let open = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed = tokio::net::TcpSocket::new_v4().unwrap();
        closed.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let chosen =
            reachable_addresses(&[closed.local_addr().unwrap(), open.local_addr().unwrap()]).await;
        assert_eq!(chosen, [open.local_addr().unwrap()]);
    }

    #[test]
    fn ignores_unusable_advertised_addresses() {
        for address in [
            "0.0.0.0",
            "127.0.0.1",
            "255.255.255.255",
            "ff02::1",
            "fe80::123",
        ] {
            assert_eq!(
                endpoint(&ScopedIp::from(address.parse::<IpAddr>().unwrap()), 24800),
                None
            );
        }
        let address = ScopedIp::from("fd00::123".parse::<IpAddr>().unwrap());
        assert_eq!(
            endpoint(&address, 24801).unwrap().to_string(),
            "[fd00::123]:24801"
        );
    }

    #[tokio::test]
    #[ignore = "requires multicast on an active LAN interface"]
    async fn discovers_a_live_service_on_a_non_default_port() {
        let mdns_port = std::net::UdpSocket::bind("0.0.0.0:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let publisher = ServiceDaemon::new_with_port(mdns_port).unwrap();
        let discovery = Discovery {
            daemon: ServiceDaemon::new_with_port(mdns_port).map_err(|error| error.to_string()),
            instance: "lan-test-client".into(),
            results: Mutex::default(),
        };
        let listener = tokio::net::TcpListener::bind("0.0.0.0:0").await.unwrap();
        let announcement = Announcement {
            name: "LAN test host".into(),
            ip: Ipv4Addr::UNSPECIFIED.into(),
            port: listener.local_addr().unwrap().port(),
            tls_enabled: true,
        };
        publisher
            .register(announcement.service_info("lan-test-host").unwrap())
            .unwrap();
        let hosts = discovery.search().await.unwrap();
        let host = hosts
            .iter()
            .find(|host| host.name == announcement.name)
            .unwrap();
        assert!(host.reachable && host.tls_enabled);
        assert_eq!(
            host.address.parse::<SocketAddr>().unwrap().port(),
            announcement.port
        );
        assert_eq!(
            discovery.connection_addresses(&host.id, false).await,
            Err("error.discovery.tlsMismatch")
        );
        assert!(discovery.connection_addresses(&host.id, true).await.is_ok());
        drop(listener);
        assert_eq!(
            discovery.connection_addresses(&host.id, true).await,
            Err("error.discovery.unreachable")
        );
        publisher.shutdown().unwrap();
        discovery.daemon.unwrap().shutdown().unwrap();
    }
}
