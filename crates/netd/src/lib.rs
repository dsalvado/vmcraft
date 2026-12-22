//! vmcraft's privileged network helper, minus its program: the protocol, the checks,
//! and the fixed steps it runs.
//!
//! The helper is the one part of vmcraft that runs as root. It does only this:
//! - makes and removes bridges named with vmcraft's prefix, with a host address;
//! - makes persistent taps owned by the user who asks, on such a bridge, and removes
//!   that user's own taps;
//! - makes macvtaps for the user who asks on host adapters an administrator allowed
//!   (bridged networks), handing back the open device, and removes the user's own;
//! - shares the host's connection with such a bridge (NAT) through vmcraft's own
//!   nftables table (`inet vmcraft`, [`firewall`]), turning IP forwarding on.
//! - opens the USB devices an administrator allowed (by vendor and product id, and
//!   serial number if given), handing back the open device for QEMU, so the user's
//!   processes never need access to `/dev/bus/usb`.
//! - gives VMs SR-IOV virtual functions of adapters allowed for bridging ([`sriov`]):
//!   bound to `vfio-pci`, their IOMMU group's device given to the user who asks.
//!
//! Every request is checked first ([`service`]): interface names must carry vmcraft's
//! prefix and be of the expected kind, addresses must be private. Then polkit decides
//! (an [`service::Authority`]), for the process the kernel says is on the other end of
//! the socket ([`server::peer_of`]); nothing in a request says who is asking. Then `ip`
//! , `nft` or `sysctl` run with fixed arguments, without a shell ([`system`]).

pub mod client;
pub mod firewall;
pub mod hostcores;
pub mod hugepages;
pub mod install;
pub mod names;
pub mod proto;
pub mod resctrl;
pub mod server;
pub mod service;
pub mod sriov;
pub mod system;

pub use client::{Client, ClientError};
pub use proto::{Reply, Request, UsbId};
pub use service::{Action, Authority, Peer, Service};
