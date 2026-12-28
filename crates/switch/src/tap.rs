//! The DHCP server on a host bridge (host-only and shared NAT networks), through a
//! persistent tap the network helper made for this user.
//!
//! Opening a tap one owns needs no privilege, so guest packets are read here, in the
//! user's host agent, never by the root helper. The server answers as the subnet's last
//! host address with [`crate::SERVER_MAC`], and answers ARP for that address itself, so
//! the host's own address on the bridge is never claimed by anyone else.

use std::io::{self, ErrorKind};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use dhcp::LeaseRecord;
use tun_rs::{DeviceBuilder, Layer, SyncDevice};

use crate::{Dhcp, DhcpHost, MAX_FRAME, MIN_FRAME, SERVER_MAC, is_group, mac_at};

/// How often the server looks for a stop request when no frame comes.
const IDLE: Duration = Duration::from_millis(20);

/// A DHCP server reading and writing frames on a tap. Dropping it stops the server and
/// closes the tap (which stays, as the helper made it persistent).
#[derive(Debug)]
pub struct TapDhcp {
    stop: Arc<AtomicBool>,
    host: Arc<Mutex<DhcpHost>>,
    thread: Option<JoinHandle<()>>,
    tap: String,
}

impl TapDhcp {
    /// Serves `dhcp` on the existing tap `tap`, which must belong to this user.
    pub fn start(tap: &str, dhcp: Dhcp) -> io::Result<Self> {
        let device = DeviceBuilder::new()
            .name(tap)
            .layer(Layer::L2)
            // Bringing an interface up needs privilege; the helper already did.
            .inherit_enable_state()
            .build_sync()?;
        device.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let host = Arc::new(Mutex::new(DhcpHost::new(dhcp)));
        let thread = {
            let (stop, host) = (Arc::clone(&stop), Arc::clone(&host));
            std::thread::Builder::new()
                .name("tap-dhcp".into())
                .spawn(move || serve(&device, &host, &stop))?
        };
        Ok(Self {
            stop,
            host,
            thread: Some(thread),
            tap: tap.to_owned(),
        })
    }

    pub fn tap(&self) -> &str {
        &self.tap
    }

    /// Tells clients to use `dns` from their next lease or renewal on.
    pub fn set_dns(&self, dns: Vec<std::net::Ipv4Addr>) {
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .set_dns(dns);
    }

    /// The server's leases.
    pub fn leases(&self) -> Vec<LeaseRecord> {
        self.host
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .records()
    }
}

impl Drop for TapDhcp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn serve(device: &SyncDevice, host: &Mutex<DhcpHost>, stop: &AtomicBool) {
    let mut buffer = vec![0_u8; MAX_FRAME];
    while !stop.load(Ordering::SeqCst) {
        let length = match device.recv(&mut buffer) {
            Ok(length) => length,
            Err(e) if e.kind() == ErrorKind::WouldBlock || e.kind() == ErrorKind::Interrupted => {
                std::thread::sleep(IDLE);
                continue;
            }
            // The tap went away (the network was removed): nothing more to serve.
            Err(_) => return,
        };
        let Some(frame) = buffer.get(..length) else {
            continue;
        };
        if let Some(reply) = answer(host, frame) {
            // A full queue loses the reply; the client asks again.
            let _ = device.send(&reply);
        }
    }
}

/// The answer to one frame from the bridge. The bridge also floods frames for unknown
/// addresses here; only broadcasts and frames for the server are looked at.
fn answer(host: &Mutex<DhcpHost>, frame: &[u8]) -> Option<Vec<u8>> {
    if frame.len() < MIN_FRAME {
        return None;
    }
    let (destination, source) = (mac_at(frame, 0)?, mac_at(frame, 6)?);
    if is_group(&source) || source == SERVER_MAC {
        return None;
    }
    if destination != SERVER_MAC && destination != [0xff; 6] {
        return None;
    }
    host.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .answer(frame)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_tap_that_isnt_there_is_an_error_not_a_crash() {
        let config = dhcp::Config::new(
            std::net::Ipv4Addr::new(10, 7, 0, 0),
            24,
            std::net::Ipv4Addr::new(10, 7, 0, 254),
            None,
            vec![],
            600,
        )
        .unwrap();
        // Without the privilege to make taps, opening a missing one fails.
        assert!(
            TapDhcp::start(
                "vmcd-missing0",
                Dhcp {
                    config,
                    leases: None
                }
            )
            .is_err()
        );
    }

    #[test]
    fn only_broadcasts_and_frames_for_the_server_are_answered() {
        let config = dhcp::Config::new(
            std::net::Ipv4Addr::new(10, 7, 0, 0),
            24,
            std::net::Ipv4Addr::new(10, 7, 0, 254),
            None,
            vec![],
            600,
        )
        .unwrap();
        let host = Mutex::new(DhcpHost::new(Dhcp {
            config,
            leases: None,
        }));
        // An ARP request for the server, sent to another MAC (as a flooded frame
        // would be), is ignored; broadcast, it is answered.
        let mut arp = vec![0x52, 0x54, 0, 0, 0, 9];
        arp.extend_from_slice(&[0x52, 0x54, 0, 1, 2, 3, 0x08, 0x06, 0, 1, 8, 0, 6, 4, 0, 1]);
        arp.extend_from_slice(&[0x52, 0x54, 0, 1, 2, 3, 10, 7, 0, 5, 0, 0, 0, 0, 0, 0]);
        arp.extend_from_slice(&[10, 7, 0, 254]);
        assert!(answer(&host, &arp).is_none());
        arp[..6].copy_from_slice(&[0xff; 6]);
        assert!(answer(&host, &arp).is_some());
        assert!(answer(&host, &arp[..10]).is_none());
    }
}
