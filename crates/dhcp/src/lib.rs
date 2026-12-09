//! vmcraft's DHCPv4 server, written from RFC 2131 and RFC 2132.
//!
//! The crate does no I/O: [`packet`] reads and writes DHCP messages, [`server`] decides
//! the answers and keeps the lease table, and [`frame`] finds messages in Ethernet
//! frames and wraps replies in them. The host agent's private-network switch and the
//! network helper feed it bytes and send what comes back. Every byte from a guest is
//! hostile: nothing here panics on any input, which the tests check with random data.

pub mod frame;
pub mod packet;
pub mod server;

pub use packet::{Mac, MessageType, Reply, Request};
pub use server::{Config, ConfigError, Destination, LeaseRecord, Outgoing, Server};

/// Answers one Ethernet frame from a guest, if it is a DHCP message that gets an
/// answer: the reply frame, sent from the server's `mac`.
pub fn answer_frame(server: &mut Server, mac: Mac, frame: &[u8], now: u64) -> Option<Vec<u8>> {
    let (source, payload) = frame::client_message(frame)?;
    let request = packet::parse(payload).ok()?;
    // The DHCP chaddr must be the frame's sender: no answering on another's behalf.
    if request.mac != source {
        return None;
    }
    let outgoing = server.handle(&request, now)?;
    let ip = server.config().server();
    frame::server_frame(mac, ip, outgoing.to, &outgoing.reply.to_bytes())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::packet::tests::{CLIENT, message};

    #[test]
    fn a_discover_frame_gets_an_offer_frame() {
        let server_ip = Ipv4Addr::new(10, 0, 0, 1);
        let config =
            Config::new(Ipv4Addr::new(10, 0, 0, 0), 24, server_ip, None, vec![], 600).unwrap();
        let mut server = Server::new(config);
        let server_mac = [0x52, 0x54, 0, 0, 0, 1];
        let discover = message(1, Ipv4Addr::UNSPECIFIED, &[]);
        let request = frame::server_frame(
            CLIENT,
            Ipv4Addr::UNSPECIFIED,
            Destination::Broadcast,
            &discover,
        )
        .unwrap();
        // Turn the server-shaped frame into a client one: ports swapped, no UDP checksum.
        let mut request = request;
        request[34..36].copy_from_slice(&68_u16.to_be_bytes());
        request[36..38].copy_from_slice(&67_u16.to_be_bytes());
        request[40..42].copy_from_slice(&[0, 0]);

        let reply = answer_frame(&mut server, server_mac, &request, 0).unwrap();
        let (from, payload) = (&reply[6..12], &reply[42..]);
        assert_eq!(from, &server_mac);
        assert_eq!(payload[0], 2, "a BOOTREPLY");
        assert_eq!(&payload[16..20], &[10, 0, 0, 2], "yiaddr");

        // A frame whose sender isn't the client named inside is ignored.
        let mut spoofed = request.clone();
        spoofed[6..12].copy_from_slice(&[0x52, 0x54, 0, 9, 9, 9]);
        assert!(answer_frame(&mut server, server_mac, &spoofed, 0).is_none());
    }
}
