//! Eclipse and Sybil resistance: at most a few inbound connections per subnet,
//! and bans by IP address that survive a restart.
//!
//! Loopback and private addresses are exempt, so local test networks and
//! container gateways keep working.

use std::{
    collections::HashMap,
    net::IpAddr,
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use libp2p::{multiaddr::Protocol, swarm::ConnectionId, Multiaddr, PeerId};
use tracing::warn;

/// Inbound connections accepted from one IPv4 /16 or IPv6 /32.
const MAX_INBOUND_PER_SUBNET: usize = 4;
const BAN_DURATION: Duration = Duration::from_secs(24 * 3600);

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

/// The public IP of `addr`, or `None` when it is exempt from limits.
fn public_ip(addr: &Multiaddr) -> Option<IpAddr> {
    let ip = addr.iter().find_map(|p| match p {
        Protocol::Ip4(ip) => Some(IpAddr::V4(ip)),
        Protocol::Ip6(ip) => Some(ip.to_canonical()),
        _ => None,
    })?;
    let exempt = match ip {
        IpAddr::V4(v4) => v4.is_loopback() || v4.is_private() || v4.is_link_local(),
        IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    };
    (!exempt).then_some(ip)
}

fn subnet(ip: IpAddr) -> u128 {
    match ip {
        IpAddr::V4(v4) => u128::from(u32::from(v4) >> 16),
        // The high bit keeps IPv6 groups apart from IPv4 ones.
        IpAddr::V6(v6) => (u128::from(v6) >> 96) | (1 << 127),
    }
}

struct Connection {
    peer: PeerId,
    ip: IpAddr,
    inbound: bool,
}

#[derive(Default)]
pub(crate) struct PeerGuard {
    connections: HashMap<ConnectionId, Connection>,
    /// IP → unix time the ban ends.
    bans: HashMap<IpAddr, u64>,
    file: Option<PathBuf>,
}

impl PeerGuard {
    /// Load the unexpired bans saved in `file`, if any.
    pub(crate) fn load(file: Option<PathBuf>) -> Self {
        let text = file.as_ref().and_then(|p| std::fs::read_to_string(p).ok());
        let bans = text
            .iter()
            .flat_map(|t| t.lines())
            .filter_map(|line| {
                let (ip, until) = line.split_once(' ')?;
                Some((ip.parse().ok()?, until.parse().ok()?))
            })
            .filter(|&(_, until)| until > now())
            .collect();
        PeerGuard { connections: HashMap::new(), bans, file }
    }

    /// Whether to keep a new connection.
    pub(crate) fn admit(
        &mut self,
        id: ConnectionId,
        peer: PeerId,
        addr: &Multiaddr,
        inbound: bool,
    ) -> bool {
        let Some(ip) = public_ip(addr) else { return true };
        if self.bans.get(&ip).is_some_and(|&until| until > now()) {
            return false;
        }
        if inbound {
            let same = self
                .connections
                .values()
                .filter(|c| c.inbound && subnet(c.ip) == subnet(ip))
                .count();
            if same >= MAX_INBOUND_PER_SUBNET {
                return false;
            }
        }
        self.connections.insert(id, Connection { peer, ip, inbound });
        true
    }

    pub(crate) fn closed(&mut self, id: ConnectionId) {
        self.connections.remove(&id);
    }

    /// Ban every address `peer` is connected from.
    pub(crate) fn ban(&mut self, peer: PeerId) {
        let until = now() + BAN_DURATION.as_secs();
        let ips: Vec<IpAddr> = self
            .connections
            .values()
            .filter(|c| c.peer == peer)
            .map(|c| c.ip)
            .collect();
        if ips.is_empty() {
            return;
        }
        self.bans.retain(|_, &mut u| u > now());
        self.bans.extend(ips.into_iter().map(|ip| (ip, until)));
        if let Some(path) = &self.file {
            let text: String = self.bans.iter().map(|(ip, u)| format!("{ip} {u}\n")).collect();
            if let Err(e) = std::fs::write(path, text) {
                warn!(path = %path.display(), "could not save the ban list: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn addr(ip: &str) -> Multiaddr {
        format!("/ip4/{ip}/tcp/30333").parse().unwrap()
    }

    fn admit(g: &mut PeerGuard, n: usize, ip: &str, inbound: bool) -> (PeerId, bool) {
        let peer = PeerId::random();
        let ok = g.admit(ConnectionId::new_unchecked(n), peer, &addr(ip), inbound);
        (peer, ok)
    }

    #[test]
    fn one_subnet_cannot_fill_the_inbound_slots() {
        let mut g = PeerGuard::default();
        for n in 0..MAX_INBOUND_PER_SUBNET {
            assert!(admit(&mut g, n, &format!("8.8.{n}.1"), true).1);
        }
        assert!(!admit(&mut g, 10, "8.8.200.1", true).1);
        // Another subnet and our own dials are unaffected.
        assert!(admit(&mut g, 11, "9.9.9.9", true).1);
        assert!(admit(&mut g, 12, "8.8.200.1", false).1);
        // A freed slot can be used again.
        g.closed(ConnectionId::new_unchecked(0));
        assert!(admit(&mut g, 13, "8.8.201.1", true).1);
    }

    #[test]
    fn local_addresses_are_exempt() {
        let mut g = PeerGuard::default();
        for n in 0..20 {
            let (peer, ok) = admit(&mut g, n, "127.0.0.1", true);
            assert!(ok);
            g.ban(peer);
        }
        assert!(admit(&mut g, 99, "127.0.0.1", true).1);
    }

    #[test]
    fn bans_apply_to_new_keys_and_survive_a_restart() {
        let file = std::env::temp_dir().join(format!("adel-bans-{}", PeerId::random()));
        let mut g = PeerGuard::load(Some(file.clone()));
        let (peer, ok) = admit(&mut g, 1, "8.8.8.8", true);
        assert!(ok);
        g.ban(peer);
        assert!(!admit(&mut g, 2, "8.8.8.8", true).1);

        let mut restarted = PeerGuard::load(Some(file.clone()));
        assert!(!admit(&mut restarted, 3, "8.8.8.8", false).1);
        std::fs::remove_file(file).ok();
    }
}
