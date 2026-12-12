//! USB devices for VMs, without giving vmcraft or QEMU access to `/dev/bus/usb`.
//!
//! The network helper (`netd`, root) keeps the list of devices an administrator
//! allowed, by vendor and product id and optionally serial number. Asked for the device
//! at a port, it reads the device's ids itself from sysfs, opens its node only if they
//! are allowed, and hands the open device to this process over its socket. QEMU gets it
//! through `add-fd` and opens it as `/dev/fdset/<n>` (`usb-host,hostdevice=`).
//!
//! Allowing a device asks for an administrator's password once (polkit
//! `usb.configure`); giving an allowed one to a VM asks nothing (`usb.attach`), as
//! bridging onto an allowed adapter does (decided 12 Dec 2026).

use std::os::fd::OwnedFd;
use std::path::Path;

use netd::{Client, ClientError, Request, UsbId};
use serde_json::Value;

/// The first helper protocol with USB (`usb.open`, `usb.allow`).
pub const USB_PROTOCOL: u64 = 4;

#[derive(Debug, thiserror::Error)]
pub enum UsbError {
    #[error(
        "USB devices for VMs need vmcraft's system helper, which isn't running; install the system components (host.setup)"
    )]
    NotRunning,
    #[error(
        "the installed system helper is older than this vmcraft and can't open USB devices; install the system components again (host.setup)"
    )]
    TooOld,
    #[error("{0}")]
    Refused(String),
    #[error("the system helper: {0}")]
    Helper(String),
}

impl From<ClientError> for UsbError {
    fn from(error: ClientError) -> Self {
        match error {
            ClientError::NotRunning(_) => Self::NotRunning,
            ClientError::Denied(message)
            | ClientError::Invalid(message)
            | ClientError::Failed(message) => Self::Refused(message),
            other => Self::Helper(other.to_string()),
        }
    }
}

/// A device the helper opened.
#[derive(Debug)]
pub struct Opened {
    pub port: String,
    pub bus: u16,
    pub address: u16,
    pub vendor: String,
    pub product: String,
    pub device: OwnedFd,
}

fn connect(socket: &Path) -> Result<Client, UsbError> {
    let mut client = Client::connect(socket)?;
    let hello = client.call(&Request::Hello)?;
    if hello.get("protocol").and_then(Value::as_u64).unwrap_or(0) < USB_PROTOCOL {
        return Err(UsbError::TooOld);
    }
    Ok(client)
}

/// The devices an administrator allowed.
pub fn allowed(socket: &Path) -> Result<Vec<UsbId>, UsbError> {
    let listed = connect(socket)?.call(&Request::List)?;
    Ok(listed
        .get("usb")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter_map(|id| serde_json::from_value::<UsbId>(id.clone()).ok())
                .filter(UsbId::is_valid)
                .collect()
        })
        .unwrap_or_default())
}

/// Lets VMs be given the devices `id` names. Asks for an administrator's password.
pub fn allow(socket: &Path, id: &UsbId) -> Result<(), UsbError> {
    connect(socket)?.call(&Request::UsbAllow(id.clone()))?;
    Ok(())
}

/// Stops VMs being given the devices `id` names; ones already given stay.
pub fn forget(socket: &Path, id: &UsbId) -> Result<(), UsbError> {
    connect(socket)?.call(&Request::UsbForget(id.clone()))?;
    Ok(())
}

/// Opens the allowed device at `port` (`1-4.2`), through the helper.
pub fn open(socket: &Path, port: &str) -> Result<Opened, UsbError> {
    let (result, device) = connect(socket)?
        .call_with_device(&Request::UsbOpen {
            port: port.to_owned(),
        })
        .map_err(|error| match UsbError::from(error) {
            // The helper names its own request; people allow devices with the command.
            UsbError::Refused(message) => {
                UsbError::Refused(message.replace("(usb.allow)", "(host.usb-allow)"))
            }
            other => other,
        })?;
    let device =
        device.ok_or_else(|| UsbError::Helper(format!("no device came for port {port}")))?;
    let number = |name: &str| {
        result
            .get(name)
            .and_then(Value::as_u64)
            .and_then(|n| u16::try_from(n).ok())
    };
    let text = |name: &str| {
        result
            .get(name)
            .and_then(Value::as_str)
            .filter(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .map(str::to_owned)
    };
    match (
        number("bus"),
        number("address"),
        text("vendor"),
        text("product"),
    ) {
        (Some(bus), Some(address), Some(vendor), Some(product)) => Ok(Opened {
            port: port.to_owned(),
            bus,
            address,
            vendor,
            product,
            device,
        }),
        _ => Err(UsbError::Helper("its answer can't be read".into())),
    }
}

/// The path QEMU opens a file set by: `/dev/fdset/<id>`.
pub fn fdset_path(id: u64) -> String {
    format!("/dev/fdset/{id}")
}
