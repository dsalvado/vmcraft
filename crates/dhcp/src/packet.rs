//! DHCPv4 messages (RFC 2131) and their options (RFC 2132), read and written.
//!
//! A message is BOOTP's fixed 236 bytes, the magic cookie, then options as
//! type-length-value triples. Everything a guest sends is hostile: lengths are checked
//! before every read, options may not run past the message, each option appears at most
//! once (the first wins), and only the options vmcraft uses are kept. Option overload
//! (52), which moves options into the `sname` and `file` fields, is ignored: the fields
//! are never read.

use std::net::Ipv4Addr;

/// The fixed part of a BOOTP message.
const FIXED: usize = 236;
const COOKIE: [u8; 4] = [99, 130, 83, 99];
/// The largest message read. A DHCP message fits one Ethernet frame.
pub const MAX_MESSAGE: usize = 1500;
/// Replies are padded to BOOTP's minimum size, which some clients still expect.
const MIN_REPLY: usize = 300;

/// A client's hardware address.
pub type Mac = [u8; 6];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageType {
    Discover,
    Offer,
    Request,
    Decline,
    Ack,
    Nak,
    Release,
    Inform,
}

impl MessageType {
    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            1 => Self::Discover,
            2 => Self::Offer,
            3 => Self::Request,
            4 => Self::Decline,
            5 => Self::Ack,
            6 => Self::Nak,
            7 => Self::Release,
            8 => Self::Inform,
            _ => return None,
        })
    }

    fn code(self) -> u8 {
        match self {
            Self::Discover => 1,
            Self::Offer => 2,
            Self::Request => 3,
            Self::Decline => 4,
            Self::Ack => 5,
            Self::Nak => 6,
            Self::Release => 7,
            Self::Inform => 8,
        }
    }
}

/// Why a message was not read. The server drops such messages without answering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Malformed {
    TooShort,
    TooLong,
    NotARequest,
    NotEthernet,
    NoCookie,
    OptionOverrun,
    NoMessageType,
    UnknownMessageType,
    BadAddress,
}

/// A client's message: the fields and options the server uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub kind: MessageType,
    pub xid: u32,
    /// The client asked for broadcast replies.
    pub broadcast: bool,
    /// The client's own address, when it already has one (renewing, INFORM).
    pub ciaddr: Ipv4Addr,
    /// A relay agent's address; vmcraft serves its own network only.
    pub giaddr: Ipv4Addr,
    pub mac: Mac,
    /// Option 50: the address the client asks for.
    pub requested: Option<Ipv4Addr>,
    /// Option 54: the server the client chose.
    pub server: Option<Ipv4Addr>,
}

fn ip_at(bytes: &[u8], at: usize) -> Option<Ipv4Addr> {
    let quad: [u8; 4] = bytes.get(at..at.checked_add(4)?)?.try_into().ok()?;
    Some(Ipv4Addr::from(quad))
}

/// Reads a client's message.
pub fn parse(bytes: &[u8]) -> Result<Request, Malformed> {
    if bytes.len() > MAX_MESSAGE {
        return Err(Malformed::TooLong);
    }
    if bytes.len() < FIXED + COOKIE.len() {
        return Err(Malformed::TooShort);
    }
    let byte = |at: usize| bytes.get(at).copied().ok_or(Malformed::TooShort);
    // op 1 is BOOTREQUEST; htype 1 and hlen 6 are Ethernet.
    if byte(0)? != 1 {
        return Err(Malformed::NotARequest);
    }
    if byte(1)? != 1 || byte(2)? != 6 {
        return Err(Malformed::NotEthernet);
    }
    let xid = u32::from_be_bytes(
        bytes
            .get(4..8)
            .and_then(|b| b.try_into().ok())
            .ok_or(Malformed::TooShort)?,
    );
    let broadcast = byte(10)? & 0x80 != 0;
    let ciaddr = ip_at(bytes, 12).ok_or(Malformed::TooShort)?;
    let giaddr = ip_at(bytes, 24).ok_or(Malformed::TooShort)?;
    let mac: Mac = bytes
        .get(28..34)
        .and_then(|b| b.try_into().ok())
        .ok_or(Malformed::TooShort)?;
    // A group, all-zero or broadcast address can't be a client.
    if mac[0] & 1 == 1 || mac == [0; 6] {
        return Err(Malformed::BadAddress);
    }
    if bytes.get(FIXED..FIXED + 4) != Some(&COOKIE[..]) {
        return Err(Malformed::NoCookie);
    }

    let mut kind = None;
    let mut requested = None;
    let mut server = None;
    let mut at = FIXED + COOKIE.len();
    // Options may end without an End option at the end of the message.
    while let Some(&code) = bytes.get(at) {
        match code {
            0 => {
                at = at.saturating_add(1);
                continue;
            }
            255 => break,
            _ => {}
        }
        let len = usize::from(
            *bytes
                .get(at.saturating_add(1))
                .ok_or(Malformed::OptionOverrun)?,
        );
        let start = at.saturating_add(2);
        let end = start.checked_add(len).ok_or(Malformed::OptionOverrun)?;
        let value = bytes.get(start..end).ok_or(Malformed::OptionOverrun)?;
        match code {
            53 if kind.is_none() => {
                let [type_code] = value else {
                    return Err(Malformed::UnknownMessageType);
                };
                kind =
                    Some(MessageType::from_code(*type_code).ok_or(Malformed::UnknownMessageType)?);
            }
            50 if requested.is_none() && len == 4 => requested = ip_at(value, 0),
            54 if server.is_none() && len == 4 => server = ip_at(value, 0),
            _ => {}
        }
        at = end;
    }
    Ok(Request {
        kind: kind.ok_or(Malformed::NoMessageType)?,
        xid,
        broadcast,
        ciaddr,
        giaddr,
        mac,
        requested,
        server,
    })
}

/// What the server tells a client.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub kind: MessageType,
    pub xid: u32,
    pub broadcast: bool,
    pub ciaddr: Ipv4Addr,
    /// The client's address ("your address"); unspecified in NAKs and INFORM replies.
    pub yiaddr: Ipv4Addr,
    pub mac: Mac,
    pub server: Ipv4Addr,
    pub mask: Option<Ipv4Addr>,
    pub router: Option<Ipv4Addr>,
    pub dns: Vec<Ipv4Addr>,
    pub broadcast_address: Option<Ipv4Addr>,
    /// Lease time in seconds, with renewal (T1) at half and rebinding (T2) at 7/8.
    pub lease: Option<u32>,
    /// A reason for a NAK (option 56).
    pub message: Option<&'static str>,
}

impl Reply {
    /// The message as sent.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = vec![0_u8; FIXED];
        let mut put = |at: usize, bytes: &[u8]| {
            if let Some(slot) = out.get_mut(at..at.saturating_add(bytes.len())) {
                slot.copy_from_slice(bytes);
            }
        };
        put(0, &[2, 1, 6, 0]);
        put(4, &self.xid.to_be_bytes());
        put(10, &[if self.broadcast { 0x80 } else { 0 }, 0]);
        put(12, &self.ciaddr.octets());
        put(16, &self.yiaddr.octets());
        put(28, &self.mac);
        out.extend_from_slice(&COOKIE);
        let mut option = |code: u8, value: &[u8]| {
            // Every value here is short; anything longer than an option holds is
            // left out rather than sent wrong.
            if let Ok(len) = u8::try_from(value.len()) {
                out.push(code);
                out.push(len);
                out.extend_from_slice(value);
            }
        };
        option(53, &[self.kind.code()]);
        option(54, &self.server.octets());
        if let Some(lease) = self.lease {
            option(51, &lease.to_be_bytes());
            option(58, &(lease / 2).to_be_bytes());
            option(59, &(lease / 8 * 7).to_be_bytes());
        }
        if let Some(mask) = self.mask {
            option(1, &mask.octets());
        }
        if let Some(router) = self.router {
            option(3, &router.octets());
        }
        if !self.dns.is_empty() {
            let servers: Vec<u8> = self.dns.iter().take(8).flat_map(|ip| ip.octets()).collect();
            option(6, &servers);
        }
        if let Some(broadcast) = self.broadcast_address {
            option(28, &broadcast.octets());
        }
        if let Some(message) = self.message {
            option(56, message.as_bytes());
        }
        out.push(255);
        if out.len() < MIN_REPLY {
            out.resize(MIN_REPLY, 0);
        }
        out
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
pub(crate) mod tests {
    use super::*;

    pub(crate) const CLIENT: Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];

    /// A client message of type `kind` with `options` (code, value) after it.
    pub(crate) fn message(kind: u8, ciaddr: Ipv4Addr, options: &[(u8, &[u8])]) -> Vec<u8> {
        let mut bytes = vec![0_u8; FIXED];
        bytes[0..4].copy_from_slice(&[1, 1, 6, 0]);
        bytes[4..8].copy_from_slice(&0x1234_abcd_u32.to_be_bytes());
        bytes[12..16].copy_from_slice(&ciaddr.octets());
        bytes[28..34].copy_from_slice(&CLIENT);
        bytes.extend_from_slice(&COOKIE);
        bytes.extend_from_slice(&[53, 1, kind]);
        for (code, value) in options {
            bytes.push(*code);
            bytes.push(u8::try_from(value.len()).unwrap());
            bytes.extend_from_slice(value);
        }
        bytes.push(255);
        bytes
    }

    #[test]
    fn a_request_is_read() {
        let bytes = message(
            3,
            Ipv4Addr::UNSPECIFIED,
            &[(50, &[10, 0, 0, 5]), (54, &[10, 0, 0, 1]), (12, b"host")],
        );
        let request = parse(&bytes).unwrap();
        assert_eq!(request.kind, MessageType::Request);
        assert_eq!(request.xid, 0x1234_abcd);
        assert_eq!(request.mac, CLIENT);
        assert_eq!(request.requested, Some(Ipv4Addr::new(10, 0, 0, 5)));
        assert_eq!(request.server, Some(Ipv4Addr::new(10, 0, 0, 1)));
    }

    #[test]
    fn hostile_messages_are_refused() {
        let good = message(1, Ipv4Addr::UNSPECIFIED, &[]);
        let mut cases: Vec<(Vec<u8>, Malformed)> = Vec::new();
        cases.push((good[..100].to_vec(), Malformed::TooShort));
        cases.push((vec![0; MAX_MESSAGE + 1], Malformed::TooLong));
        let mut reply = good.clone();
        reply[0] = 2;
        cases.push((reply, Malformed::NotARequest));
        let mut token_ring = good.clone();
        token_ring[1] = 6;
        cases.push((token_ring, Malformed::NotEthernet));
        let mut group = good.clone();
        group[28] = 0x01;
        cases.push((group, Malformed::BadAddress));
        let mut no_cookie = good.clone();
        no_cookie[FIXED] = 0;
        cases.push((no_cookie, Malformed::NoCookie));
        let mut overrun = good[..good.len() - 1].to_vec();
        overrun.extend_from_slice(&[12, 200, b'x']);
        cases.push((overrun, Malformed::OptionOverrun));
        let mut no_type = good[..FIXED + 4].to_vec();
        no_type.push(255);
        cases.push((no_type, Malformed::NoMessageType));
        let mut odd_type = good.clone();
        odd_type[FIXED + 6] = 99;
        cases.push((odd_type, Malformed::UnknownMessageType));
        let mut long_type = good[..FIXED + 4].to_vec();
        long_type.extend_from_slice(&[53, 2, 1, 1, 255]);
        cases.push((long_type, Malformed::UnknownMessageType));
        for (bytes, expected) in cases {
            assert_eq!(parse(&bytes), Err(expected));
        }
    }

    #[test]
    fn the_first_of_a_repeated_option_wins_and_bad_lengths_are_skipped() {
        let bytes = message(
            3,
            Ipv4Addr::UNSPECIFIED,
            &[
                (50, &[10, 0, 0, 9, 9]),
                (50, &[10, 0, 0, 5]),
                (50, &[10, 0, 0, 6]),
            ],
        );
        assert_eq!(
            parse(&bytes).unwrap().requested,
            Some(Ipv4Addr::new(10, 0, 0, 5))
        );
    }

    #[test]
    fn random_bytes_never_panic() {
        // A fixed xorshift sequence, so a failure can be replayed.
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        let good = message(3, Ipv4Addr::UNSPECIFIED, &[(50, &[10, 0, 0, 5])]);
        for _ in 0..20_000 {
            let mut bytes = good.clone();
            let flips = next() % 8;
            for _ in 0..=flips {
                let at = usize::try_from(next() % bytes.len() as u64).unwrap();
                bytes[at] = u8::try_from(next() & 0xff).unwrap();
            }
            let cut = usize::try_from(next() % (bytes.len() as u64 + 1)).unwrap();
            let _ = parse(&bytes[..cut]);
            let _ = parse(&bytes);
        }
    }

    #[test]
    fn replies_carry_their_options_and_minimum_size() {
        let reply = Reply {
            kind: MessageType::Ack,
            xid: 7,
            broadcast: true,
            ciaddr: Ipv4Addr::UNSPECIFIED,
            yiaddr: Ipv4Addr::new(10, 0, 0, 5),
            mac: CLIENT,
            server: Ipv4Addr::new(10, 0, 0, 1),
            mask: Some(Ipv4Addr::new(255, 255, 255, 0)),
            router: Some(Ipv4Addr::new(10, 0, 0, 1)),
            dns: vec![Ipv4Addr::new(10, 0, 0, 1)],
            broadcast_address: Some(Ipv4Addr::new(10, 0, 0, 255)),
            lease: Some(3600),
            message: None,
        };
        let bytes = reply.to_bytes();
        assert_eq!(bytes.len(), MIN_REPLY);
        assert_eq!(bytes[0], 2, "BOOTREPLY");
        assert_eq!(&bytes[16..20], &[10, 0, 0, 5]);
        assert_eq!(bytes[10], 0x80);
        let options = &bytes[FIXED + 4..];
        assert_eq!(&options[..3], &[53, 1, 5]);
        let find = |code: u8| {
            let mut at = 0;
            while options[at] != 255 {
                if options[at] == code {
                    return Some(options[at + 2..at + 2 + options[at + 1] as usize].to_vec());
                }
                at += 2 + options[at + 1] as usize;
            }
            None
        };
        assert_eq!(find(51), Some(3600_u32.to_be_bytes().to_vec()));
        assert_eq!(find(58), Some(1800_u32.to_be_bytes().to_vec()));
        assert_eq!(find(59), Some(3150_u32.to_be_bytes().to_vec()));
        assert_eq!(find(1), Some(vec![255, 255, 255, 0]));
        assert_eq!(find(56), None);
    }
}
