//! The server's answers (RFC 2131 section 4.3) and its lease table.
//!
//! Each VM keeps its address: a lease stays tied to its MAC address after it expires or
//! is released, and is only given to another client when no address in the pool was
//! never used. The table can be saved and restored ([`Server::records`],
//! [`Server::restore`]) so addresses survive the host agent restarting.
//!
//! vmcraft serves its own networks only, so messages through a relay agent are dropped,
//! and so is anything addressed to another server.

use std::collections::{BTreeMap, HashMap};
use std::net::Ipv4Addr;

use serde::{Deserialize, Serialize};

use crate::packet::{Mac, MessageType, Reply, Request};

/// How long an offer holds its address while the client decides.
pub const OFFER_HOLD: u64 = 60;
/// How long a declined address (found in use by someone else) is left alone.
pub const DECLINE_HOLD: u64 = 600;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    Prefix,
    NotANetworkAddress,
    ServerOutside,
    RouterOutside,
    ZeroLease,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Prefix => "the subnet must be between /16 and /30",
            Self::NotANetworkAddress => "the subnet's address has host bits set",
            Self::ServerOutside => "the server's address is not a host address in the subnet",
            Self::RouterOutside => "the router's address is not a host address in the subnet",
            Self::ZeroLease => "leases can't last zero seconds",
        })
    }
}

impl std::error::Error for ConfigError {}

/// What the server hands out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    network: u32,
    prefix: u8,
    server: Ipv4Addr,
    router: Option<Ipv4Addr>,
    dns: Vec<Ipv4Addr>,
    lease: u32,
    /// Addresses never handed out, such as the host's own on a bridge.
    reserved: Vec<Ipv4Addr>,
}

impl Config {
    /// Never hands out `addresses` (at most 16), such as the host's own address when
    /// the server isn't the host. Addresses outside the network change nothing.
    #[must_use]
    pub fn with_reserved(mut self, addresses: &[Ipv4Addr]) -> Self {
        self.reserved = addresses.iter().copied().take(16).collect();
        self
    }

    /// A server at `server` on `network/prefix` (prefix 16 to 30), telling clients
    /// their router and DNS servers, with leases of `lease` seconds.
    pub fn new(
        network: Ipv4Addr,
        prefix: u8,
        server: Ipv4Addr,
        router: Option<Ipv4Addr>,
        dns: Vec<Ipv4Addr>,
        lease: u32,
    ) -> Result<Self, ConfigError> {
        if !(16..=30).contains(&prefix) {
            return Err(ConfigError::Prefix);
        }
        let mask = u32::MAX << (32 - u32::from(prefix));
        let network = u32::from(network);
        if network & !mask != 0 {
            return Err(ConfigError::NotANetworkAddress);
        }
        let config = Self {
            network,
            prefix,
            server,
            router,
            dns: dns.into_iter().take(8).collect(),
            lease,
            reserved: Vec::new(),
        };
        if !config.is_host(server) {
            return Err(ConfigError::ServerOutside);
        }
        if router.is_some_and(|r| !config.is_host(r)) {
            return Err(ConfigError::RouterOutside);
        }
        if lease == 0 {
            return Err(ConfigError::ZeroLease);
        }
        Ok(config)
    }

    /// The server's own address.
    pub fn server(&self) -> Ipv4Addr {
        self.server
    }

    fn mask(&self) -> u32 {
        u32::MAX << (32 - u32::from(self.prefix))
    }

    fn broadcast(&self) -> u32 {
        self.network | !self.mask()
    }

    /// An address a host on the network can have: inside it, neither its network nor
    /// its broadcast address.
    fn is_host(&self, ip: Ipv4Addr) -> bool {
        let ip = u32::from(ip);
        ip & self.mask() == self.network && ip != self.network && ip != self.broadcast()
    }

    /// An address the server may give a client.
    fn in_pool(&self, ip: Ipv4Addr) -> bool {
        self.is_host(ip)
            && ip != self.server
            && Some(ip) != self.router
            && !self.reserved.contains(&ip)
    }

    fn pool(&self) -> impl Iterator<Item = Ipv4Addr> + '_ {
        (self.network.saturating_add(1)..self.broadcast())
            .map(Ipv4Addr::from)
            .filter(|ip| self.in_pool(*ip))
    }
}

/// Where a reply goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Destination {
    /// To every host (255.255.255.255, Ethernet broadcast).
    Broadcast,
    /// To one client, by its address and MAC (it may not have the address yet).
    Unicast { ip: Ipv4Addr, mac: Mac },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outgoing {
    pub reply: Reply,
    pub to: Destination,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Lease {
    ip: Ipv4Addr,
    /// Seconds since 1970 when it ends.
    expires: u64,
    /// Acknowledged, not only offered.
    bound: bool,
}

/// A lease as saved and as shown with a VM's addresses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRecord {
    /// The client's MAC address, lowercase with colons.
    pub mac: String,
    pub ip: Ipv4Addr,
    pub expires: u64,
    pub bound: bool,
}

/// A DHCP server for one network.
#[derive(Debug, Clone)]
pub struct Server {
    config: Config,
    leases: BTreeMap<Mac, Lease>,
    by_ip: HashMap<Ipv4Addr, Mac>,
    declined: HashMap<Ipv4Addr, u64>,
}

impl Server {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            leases: BTreeMap::new(),
            by_ip: HashMap::new(),
            declined: HashMap::new(),
        }
    }

    /// Tells clients to use `dns` (at most 8) from their next lease or renewal on.
    pub fn set_dns(&mut self, dns: Vec<Ipv4Addr>) {
        self.config.dns = dns.into_iter().take(8).collect();
    }

    pub fn config(&self) -> &Config {
        &self.config
    }

    /// The answer to `request` at time `now` (seconds since 1970), if it gets one.
    pub fn handle(&mut self, request: &Request, now: u64) -> Option<Outgoing> {
        if request.giaddr != Ipv4Addr::UNSPECIFIED {
            return None;
        }
        self.declined.retain(|_, until| *until > now);
        match request.kind {
            MessageType::Discover => self.discover(request, now),
            MessageType::Request => self.request(request, now),
            MessageType::Decline => {
                self.decline(request, now);
                None
            }
            MessageType::Release => {
                self.release(request, now);
                None
            }
            MessageType::Inform => self.inform(request),
            MessageType::Offer | MessageType::Ack | MessageType::Nak => None,
        }
    }

    /// The address `mac` holds or last held, and when its lease ends.
    pub fn lease_of(&self, mac: &Mac) -> Option<(Ipv4Addr, u64, bool)> {
        self.leases
            .get(mac)
            .map(|lease| (lease.ip, lease.expires, lease.bound))
    }

    /// Every lease, for saving.
    pub fn records(&self) -> Vec<LeaseRecord> {
        self.leases
            .iter()
            .map(|(mac, lease)| LeaseRecord {
                mac: mac_text(mac),
                ip: lease.ip,
                expires: lease.expires,
                bound: lease.bound,
            })
            .collect()
    }

    /// Takes back saved leases, skipping any that don't fit this network: a bad MAC,
    /// an address outside the pool, or an address or MAC already restored.
    pub fn restore(&mut self, records: &[LeaseRecord]) -> usize {
        let mut skipped = 0;
        for record in records {
            let usable = parse_mac(&record.mac).filter(|mac| {
                self.config.in_pool(record.ip)
                    && !self.leases.contains_key(mac)
                    && !self.by_ip.contains_key(&record.ip)
            });
            match usable {
                Some(mac) => self.set(
                    mac,
                    Lease {
                        ip: record.ip,
                        expires: record.expires,
                        bound: record.bound,
                    },
                ),
                None => skipped += 1,
            }
        }
        skipped
    }

    fn set(&mut self, mac: Mac, lease: Lease) {
        if let Some(old) = self.leases.insert(mac, lease)
            && old.ip != lease.ip
        {
            self.by_ip.remove(&old.ip);
        }
        if let Some(previous) = self.by_ip.insert(lease.ip, mac)
            && previous != mac
        {
            self.leases.remove(&previous);
        }
    }

    fn forget(&mut self, mac: &Mac) {
        if let Some(lease) = self.leases.remove(mac) {
            self.by_ip.remove(&lease.ip);
        }
    }

    /// Whether `ip` may go to `mac` now: in the pool, not declined, and not held by
    /// another client's lease that is still running.
    fn available(&self, ip: Ipv4Addr, mac: &Mac, now: u64) -> bool {
        self.config.in_pool(ip)
            && !self.declined.contains_key(&ip)
            && match self.by_ip.get(&ip) {
                None => true,
                Some(holder) if holder == mac => true,
                Some(holder) => self
                    .leases
                    .get(holder)
                    .is_none_or(|lease| lease.expires <= now),
            }
    }

    /// The address for `mac`: the one it had, the one it asks for, a never-used one,
    /// or the one whose lease ended longest ago.
    fn choose(&self, mac: &Mac, asked: Option<Ipv4Addr>, now: u64) -> Option<Ipv4Addr> {
        if let Some(lease) = self.leases.get(mac)
            && self.available(lease.ip, mac, now)
        {
            return Some(lease.ip);
        }
        if let Some(ip) = asked
            && self.available(ip, mac, now)
        {
            return Some(ip);
        }
        let never_used = self
            .config
            .pool()
            .find(|ip| !self.by_ip.contains_key(ip) && !self.declined.contains_key(ip));
        if never_used.is_some() {
            return never_used;
        }
        self.leases
            .values()
            .filter(|lease| lease.expires <= now && !self.declined.contains_key(&lease.ip))
            .min_by_key(|lease| lease.expires)
            .map(|lease| lease.ip)
    }

    fn reply(&self, request: &Request, kind: MessageType, yiaddr: Ipv4Addr) -> Reply {
        let config = &self.config;
        let nak = kind == MessageType::Nak;
        Reply {
            kind,
            xid: request.xid,
            broadcast: request.broadcast,
            ciaddr: if nak {
                Ipv4Addr::UNSPECIFIED
            } else {
                request.ciaddr
            },
            yiaddr,
            mac: request.mac,
            server: config.server,
            mask: (!nak).then(|| Ipv4Addr::from(config.mask())),
            router: if nak { None } else { config.router },
            dns: if nak { Vec::new() } else { config.dns.clone() },
            broadcast_address: (!nak).then(|| Ipv4Addr::from(config.broadcast())),
            lease: (!nak && yiaddr != Ipv4Addr::UNSPECIFIED).then_some(config.lease),
            message: nak.then_some("address not available on this network"),
        }
    }

    /// RFC 2131 4.1: NAKs are broadcast; a client with an address gets it unicast;
    /// otherwise broadcast if it asked, else unicast to the address it is being given.
    fn deliver(&self, request: &Request, reply: Reply) -> Outgoing {
        let to = if reply.kind == MessageType::Nak {
            Destination::Broadcast
        } else if request.ciaddr != Ipv4Addr::UNSPECIFIED {
            Destination::Unicast {
                ip: request.ciaddr,
                mac: request.mac,
            }
        } else if request.broadcast || reply.yiaddr == Ipv4Addr::UNSPECIFIED {
            Destination::Broadcast
        } else {
            Destination::Unicast {
                ip: reply.yiaddr,
                mac: request.mac,
            }
        };
        Outgoing { reply, to }
    }

    fn discover(&mut self, request: &Request, now: u64) -> Option<Outgoing> {
        let ip = self.choose(&request.mac, request.requested, now)?;
        let held = self.leases.get(&request.mac).copied();
        let expires = match held {
            // A bound lease keeps its time; the client is only asking again.
            Some(lease) if lease.ip == ip && lease.bound => {
                lease.expires.max(now.saturating_add(OFFER_HOLD))
            }
            _ => now.saturating_add(OFFER_HOLD),
        };
        let bound = held.is_some_and(|lease| lease.ip == ip && lease.bound && lease.expires > now);
        self.set(request.mac, Lease { ip, expires, bound });
        let reply = self.reply(request, MessageType::Offer, ip);
        Some(self.deliver(request, reply))
    }

    fn request(&mut self, request: &Request, now: u64) -> Option<Outgoing> {
        let wanted = match (request.server, request.requested) {
            // SELECTING: the client answers an offer.
            (Some(server), _) if server != self.config.server => {
                // It chose another server: let our offer go.
                if self
                    .leases
                    .get(&request.mac)
                    .is_some_and(|lease| !lease.bound)
                {
                    self.forget(&request.mac);
                }
                return None;
            }
            (Some(_), Some(ip)) => ip,
            (Some(_), None) => return None,
            // INIT-REBOOT: the client asks to keep an address.
            (None, Some(ip)) => ip,
            // RENEWING or REBINDING: the client has the address already.
            (None, None) if request.ciaddr != Ipv4Addr::UNSPECIFIED => request.ciaddr,
            (None, None) => return None,
        };
        let ours = match self.leases.get(&request.mac) {
            Some(lease) => lease.ip == wanted && self.available(wanted, &request.mac, now),
            // No record (the table was lost): the address is the client's if free.
            None => self.available(wanted, &request.mac, now),
        };
        if !ours {
            let reply = self.reply(request, MessageType::Nak, Ipv4Addr::UNSPECIFIED);
            return Some(self.deliver(request, reply));
        }
        self.set(
            request.mac,
            Lease {
                ip: wanted,
                expires: now.saturating_add(u64::from(self.config.lease)),
                bound: true,
            },
        );
        let reply = self.reply(request, MessageType::Ack, wanted);
        Some(self.deliver(request, reply))
    }

    fn decline(&mut self, request: &Request, now: u64) {
        let Some(ip) = request.requested else { return };
        if self
            .leases
            .get(&request.mac)
            .is_some_and(|lease| lease.ip == ip)
        {
            self.forget(&request.mac);
            self.declined.insert(ip, now.saturating_add(DECLINE_HOLD));
        }
    }

    fn release(&mut self, request: &Request, now: u64) {
        if let Some(lease) = self.leases.get_mut(&request.mac)
            && lease.ip == request.ciaddr
        {
            // Kept, ended: the VM gets the same address next time.
            lease.expires = now;
            lease.bound = false;
        }
    }

    fn inform(&self, request: &Request) -> Option<Outgoing> {
        if request.ciaddr == Ipv4Addr::UNSPECIFIED || !self.config.is_host(request.ciaddr) {
            return None;
        }
        let mut reply = self.reply(request, MessageType::Ack, Ipv4Addr::UNSPECIFIED);
        reply.lease = None;
        Some(self.deliver(request, reply))
    }
}

/// `52:54:00:12:34:56`.
pub fn mac_text(mac: &Mac) -> String {
    mac.iter()
        .map(|b| format!("{b:02x}"))
        .collect::<Vec<_>>()
        .join(":")
}

fn parse_mac(text: &str) -> Option<Mac> {
    let parts: Vec<&str> = text.split(':').collect();
    if parts.len() != 6 {
        return None;
    }
    let mut mac = [0_u8; 6];
    for (slot, part) in mac.iter_mut().zip(parts) {
        if part.len() != 2 {
            return None;
        }
        *slot = u8::from_str_radix(part, 16).ok()?;
    }
    (mac[0] & 1 == 0 && mac != [0; 6]).then_some(mac)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;
    use crate::packet::parse;
    use crate::packet::tests::{CLIENT, message};

    const SERVER: Ipv4Addr = Ipv4Addr::new(10, 0, 0, 1);
    const NONE: Ipv4Addr = Ipv4Addr::UNSPECIFIED;

    fn server(prefix: u8) -> Server {
        Server::new(
            Config::new(
                Ipv4Addr::new(10, 0, 0, 0),
                prefix,
                SERVER,
                Some(SERVER),
                vec![SERVER],
                3600,
            )
            .unwrap(),
        )
    }

    fn send(
        server: &mut Server,
        kind: u8,
        ciaddr: Ipv4Addr,
        options: &[(u8, &[u8])],
        now: u64,
    ) -> Option<Outgoing> {
        server.handle(&parse(&message(kind, ciaddr, options)).unwrap(), now)
    }

    fn other(request_bytes: Vec<u8>, mac: Mac) -> Request {
        let mut request = parse(&request_bytes).unwrap();
        request.mac = mac;
        request
    }

    #[test]
    fn configs_are_checked() {
        let net = Ipv4Addr::new(10, 0, 0, 0);
        assert_eq!(
            Config::new(net, 8, SERVER, None, vec![], 60),
            Err(ConfigError::Prefix)
        );
        assert_eq!(
            Config::new(Ipv4Addr::new(10, 0, 0, 1), 24, SERVER, None, vec![], 60),
            Err(ConfigError::NotANetworkAddress)
        );
        assert_eq!(
            Config::new(net, 24, Ipv4Addr::new(10, 0, 0, 255), None, vec![], 60),
            Err(ConfigError::ServerOutside)
        );
        assert_eq!(
            Config::new(
                net,
                24,
                SERVER,
                Some(Ipv4Addr::new(10, 0, 1, 1)),
                vec![],
                60
            ),
            Err(ConfigError::RouterOutside)
        );
        assert_eq!(
            Config::new(net, 24, SERVER, None, vec![], 0),
            Err(ConfigError::ZeroLease)
        );
    }

    #[test]
    fn discover_offer_request_ack() {
        let mut server = server(24);
        let offer = send(&mut server, 1, NONE, &[], 1000).unwrap();
        assert_eq!(offer.reply.kind, MessageType::Offer);
        let ip = offer.reply.yiaddr;
        assert_eq!(
            ip,
            Ipv4Addr::new(10, 0, 0, 2),
            "the first free address after the server"
        );
        assert_eq!(offer.to, Destination::Unicast { ip, mac: CLIENT });
        assert_eq!(offer.reply.lease, Some(3600));
        assert_eq!(
            server.lease_of(&CLIENT),
            Some((ip, 1000 + OFFER_HOLD, false))
        );

        let ack = send(
            &mut server,
            3,
            NONE,
            &[(50, &ip.octets()), (54, &SERVER.octets())],
            1001,
        )
        .unwrap();
        assert_eq!(ack.reply.kind, MessageType::Ack);
        assert_eq!(ack.reply.yiaddr, ip);
        assert_eq!(ack.reply.router, Some(SERVER));
        assert_eq!(ack.reply.mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert_eq!(server.lease_of(&CLIENT), Some((ip, 1001 + 3600, true)));

        // Renewing: unicast to the address the client has.
        let renew = send(&mut server, 3, ip, &[], 2000).unwrap();
        assert_eq!(renew.reply.kind, MessageType::Ack);
        assert_eq!(renew.to, Destination::Unicast { ip, mac: CLIENT });
        assert_eq!(server.lease_of(&CLIENT).unwrap().1, 2000 + 3600);
    }

    #[test]
    fn a_vm_keeps_its_address_after_release_and_expiry() {
        let mut server = server(24);
        let ip = send(&mut server, 1, NONE, &[], 0).unwrap().reply.yiaddr;
        send(
            &mut server,
            3,
            NONE,
            &[(50, &ip.octets()), (54, &SERVER.octets())],
            0,
        )
        .unwrap();
        assert!(
            send(&mut server, 7, ip, &[], 10).is_none(),
            "RELEASE gets no answer"
        );
        assert_eq!(server.lease_of(&CLIENT), Some((ip, 10, false)));
        // A new client gets another address while unused ones remain.
        let newcomer = other(message(1, NONE, &[]), [0x52, 0x54, 0, 0, 0, 2]);
        let theirs = server.handle(&newcomer, 20).unwrap().reply.yiaddr;
        assert_ne!(theirs, ip);
        // Days later, the first client is offered its old address again.
        assert_eq!(
            send(&mut server, 1, NONE, &[], 999_999)
                .unwrap()
                .reply
                .yiaddr,
            ip
        );
    }

    #[test]
    fn asking_for_an_address_works_only_when_it_is_free() {
        let mut server = server(24);
        let wanted = Ipv4Addr::new(10, 0, 0, 50);
        assert_eq!(
            send(&mut server, 1, NONE, &[(50, &wanted.octets())], 0)
                .unwrap()
                .reply
                .yiaddr,
            wanted
        );
        let mut second = other(
            message(1, NONE, &[(50, &wanted.octets())]),
            [0x52, 0x54, 0, 0, 0, 2],
        );
        assert_ne!(
            server.handle(&second, 1).unwrap().reply.yiaddr,
            wanted,
            "held by the first offer"
        );
        // Asking for the server's own address, or one outside the network, is ignored.
        for odd in [SERVER, Ipv4Addr::new(192, 168, 0, 9)] {
            second = other(
                message(1, NONE, &[(50, &odd.octets())]),
                [0x52, 0x54, 0, 0, 0, 3],
            );
            assert_ne!(server.handle(&second, 2).unwrap().reply.yiaddr, odd);
        }
    }

    #[test]
    fn wrong_addresses_are_naked_and_other_servers_are_left_alone() {
        let mut server = server(24);
        let ip = send(&mut server, 1, NONE, &[], 0).unwrap().reply.yiaddr;
        // INIT-REBOOT with an address from another network.
        let nak = send(&mut server, 3, NONE, &[(50, &[192, 168, 1, 7])], 1).unwrap();
        assert_eq!(nak.reply.kind, MessageType::Nak);
        assert_eq!(nak.to, Destination::Broadcast);
        assert_eq!(nak.reply.yiaddr, NONE);
        assert_eq!(nak.reply.lease, None);
        assert_eq!(nak.reply.router, None);
        // Selecting another server's offer: no answer, and our offer is let go.
        assert!(
            send(
                &mut server,
                3,
                NONE,
                &[(50, &ip.octets()), (54, &[10, 0, 0, 9])],
                2
            )
            .is_none()
        );
        assert_eq!(server.lease_of(&CLIENT), None);
        // A request with neither an address nor a server is dropped.
        assert!(send(&mut server, 3, NONE, &[], 3).is_none());
        // Relayed messages are dropped.
        let mut relayed = parse(&message(1, NONE, &[])).unwrap();
        relayed.giaddr = Ipv4Addr::new(10, 0, 0, 254);
        assert!(server.handle(&relayed, 4).is_none());
    }

    #[test]
    fn a_lost_table_lets_clients_keep_free_addresses() {
        let mut server = server(24);
        let wanted = Ipv4Addr::new(10, 0, 0, 77);
        let ack = send(&mut server, 3, NONE, &[(50, &wanted.octets())], 0).unwrap();
        assert_eq!(ack.reply.kind, MessageType::Ack);
        assert_eq!(server.lease_of(&CLIENT).unwrap().0, wanted);
        // But not one another VM holds.
        let thief = other(
            message(3, NONE, &[(50, &wanted.octets())]),
            [0x52, 0x54, 0, 0, 0, 2],
        );
        assert_eq!(
            server.handle(&thief, 1).unwrap().reply.kind,
            MessageType::Nak
        );
    }

    #[test]
    fn a_declined_address_is_set_aside() {
        let mut server = server(24);
        let ip = send(&mut server, 1, NONE, &[], 0).unwrap().reply.yiaddr;
        send(
            &mut server,
            3,
            NONE,
            &[(50, &ip.octets()), (54, &SERVER.octets())],
            0,
        )
        .unwrap();
        assert!(send(&mut server, 4, NONE, &[(50, &ip.octets())], 5).is_none());
        assert_eq!(server.lease_of(&CLIENT), None);
        assert_ne!(send(&mut server, 1, NONE, &[], 6).unwrap().reply.yiaddr, ip);
        // After the hold, it may be used again.
        let newcomer = other(
            message(1, NONE, &[(50, &ip.octets())]),
            [0x52, 0x54, 0, 0, 0, 2],
        );
        assert_eq!(
            server
                .handle(&newcomer, 5 + DECLINE_HOLD + 1)
                .unwrap()
                .reply
                .yiaddr,
            ip
        );
    }

    #[test]
    fn a_full_pool_reuses_the_longest_expired_lease_or_offers_nothing() {
        // A /30 has two host addresses: the server and one for clients.
        let mut server = Server::new(
            Config::new(Ipv4Addr::new(10, 0, 0, 0), 30, SERVER, None, vec![], 100).unwrap(),
        );
        let ip = send(&mut server, 1, NONE, &[], 0).unwrap().reply.yiaddr;
        assert_eq!(ip, Ipv4Addr::new(10, 0, 0, 2));
        send(
            &mut server,
            3,
            NONE,
            &[(50, &ip.octets()), (54, &SERVER.octets())],
            0,
        )
        .unwrap();
        let newcomer = other(message(1, NONE, &[]), [0x52, 0x54, 0, 0, 0, 2]);
        assert!(
            server.handle(&newcomer, 50).is_none(),
            "the only address is leased"
        );
        let offer = server.handle(&newcomer, 101).unwrap();
        assert_eq!(offer.reply.yiaddr, ip, "the expired lease is reused");
        assert_eq!(server.lease_of(&CLIENT), None);
    }

    #[test]
    fn reserved_addresses_are_never_handed_out() {
        // The server at the last address, the host at the first, no router.
        let config = Config::new(
            Ipv4Addr::new(10, 0, 0, 0),
            24,
            Ipv4Addr::new(10, 0, 0, 254),
            None,
            vec![],
            600,
        )
        .unwrap()
        .with_reserved(&[SERVER]);
        let mut server = Server::new(config);
        assert_eq!(
            send(&mut server, 1, NONE, &[(50, &SERVER.octets())], 0)
                .unwrap()
                .reply
                .yiaddr,
            Ipv4Addr::new(10, 0, 0, 2),
            "neither the host's address, even when asked for"
        );
        let ack = send(&mut server, 3, NONE, &[(50, &SERVER.octets())], 1).unwrap();
        assert_eq!(ack.reply.kind, MessageType::Nak);
    }

    #[test]
    fn inform_gets_settings_without_an_address() {
        let mut server = server(24);
        let ack = send(&mut server, 8, Ipv4Addr::new(10, 0, 0, 40), &[], 0).unwrap();
        assert_eq!(ack.reply.kind, MessageType::Ack);
        assert_eq!(ack.reply.yiaddr, NONE);
        assert_eq!(ack.reply.lease, None);
        assert_eq!(ack.reply.mask, Some(Ipv4Addr::new(255, 255, 255, 0)));
        assert!(send(&mut server, 8, NONE, &[], 0).is_none());
        assert!(send(&mut server, 8, Ipv4Addr::new(8, 8, 8, 8), &[], 0).is_none());
    }

    #[test]
    fn leases_are_saved_and_restored_with_bad_records_skipped() {
        let mut first = server(24);
        let ip = send(&mut first, 1, NONE, &[], 0).unwrap().reply.yiaddr;
        send(
            &mut first,
            3,
            NONE,
            &[(50, &ip.octets()), (54, &SERVER.octets())],
            0,
        )
        .unwrap();
        let records = first.records();
        assert_eq!(records[0].mac, "52:54:00:12:34:56");
        let text = serde_json::to_string(&records).unwrap();

        let mut saved: Vec<LeaseRecord> = serde_json::from_str(&text).unwrap();
        let record = |mac: &str, ip: [u8; 4]| LeaseRecord {
            mac: mac.into(),
            ip: Ipv4Addr::from(ip),
            expires: 0,
            bound: false,
        };
        saved.extend([
            record("52:54:00:00:00:02", [10, 0, 0, 2]),
            record("52:54:00:12:34:56", [10, 0, 0, 9]),
            record("not a mac", [10, 0, 0, 10]),
            record("01:00:5e:00:00:01", [10, 0, 0, 11]),
            record("52:54:00:00:00:03", [10, 0, 0, 1]),
            record("52:54:00:00:00:04", [10, 0, 1, 5]),
        ]);
        let mut second = server(24);
        assert_eq!(second.restore(&saved), 6);
        assert_eq!(second.lease_of(&CLIENT), Some((ip, 3600, true)));
        assert_eq!(
            send(&mut second, 3, ip, &[], 10).unwrap().reply.kind,
            MessageType::Ack
        );
    }
}
