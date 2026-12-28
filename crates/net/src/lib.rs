//! Host networks: the named networks VM adapters attach to.
//!
//! A VM's spec names a network (`lab-nat`, `office`) and its mode, never host details.
//! Each host keeps its own registry of networks in `networks.json` in the user's config
//! folder (`$XDG_CONFIG_HOME/vmcraft`, else `~/.config/vmcraft`), mapping each name to
//! what the host builds for it: a subnet, DHCP, and for bridged networks the host's
//! adapter. Moving a VM to another host (M7) checks a network of the same name and mode
//! exists there.
//!
//! The file is the user's, but it is read as hostile: size-capped, versioned, unknown
//! fields refused, and every network checked as when it was made. A file that can't be
//! read is reported and left alone. Changes take a lock, read the file again, and replace
//! it in one step, so the CLI, the agent and the window never lose each other's changes.

pub mod interfaces;

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use spec::NetworkAttachment;

/// The format this code reads and writes.
pub const NETWORKS_VERSION: u32 = 1;
/// The largest registry read.
pub const MAX_FILE: u64 = 1 << 20;
/// The most networks a host keeps.
pub const MAX_NETWORKS: usize = 256;
/// Names that mean something else where a network is chosen (`vm.network`): a VM's own
/// NAT, and no network.
pub const RESERVED_NAMES: &[&str] = &["nat", "disconnected"];
/// The registry's file name.
pub const NETWORKS_FILE: &str = "networks.json";

/// What a network gives the VMs on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Mode {
    /// VMs reach out through the host and see each other.
    Nat,
    /// VMs and this computer see each other, nothing else.
    HostOnly,
    /// Only the VMs on it see each other.
    Private,
    /// VMs appear on the network of one of the host's adapters.
    Bridged,
}

impl Mode {
    pub const ALL: [Self; 4] = [Self::Nat, Self::HostOnly, Self::Private, Self::Bridged];

    /// The mode's name in the registry and in commands.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Nat => "nat",
            Self::HostOnly => "host-only",
            Self::Private => "private",
            Self::Bridged => "bridged",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }

    /// The adapter attachment for a network of this mode named `network`.
    pub fn attachment(self, network: String) -> NetworkAttachment {
        match self {
            Self::Nat => NetworkAttachment::NatNetwork {
                network,
                forwards: Vec::new(),
            },
            Self::HostOnly => NetworkAttachment::HostOnly { network },
            Self::Private => NetworkAttachment::Private { network },
            Self::Bridged => NetworkAttachment::Bridged { network },
        }
    }

    /// The mode of the named network `attachment` attaches to, with its name.
    pub fn of(attachment: &NetworkAttachment) -> Option<(Self, &str)> {
        match attachment {
            NetworkAttachment::NatNetwork { network, .. } => Some((Self::Nat, network)),
            NetworkAttachment::HostOnly { network } => Some((Self::HostOnly, network)),
            NetworkAttachment::Private { network } => Some((Self::Private, network)),
            NetworkAttachment::Bridged { network } => Some((Self::Bridged, network)),
            NetworkAttachment::Nat { .. } | NetworkAttachment::Disconnected {} => None,
        }
    }

    /// Whether networks of this mode have a subnet vmcraft addresses: always for NAT and
    /// host-only, optionally for private, never for bridged (the host's network does).
    fn subnet_rule(self) -> Rule {
        match self {
            Self::Nat | Self::HostOnly => Rule::Required,
            Self::Private => Rule::Optional,
            Self::Bridged => Rule::Never,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Required,
    Optional,
    Never,
}

/// An IPv4 subnet in a private range, such as `192.168.100.0/24`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Subnet {
    address: Ipv4Addr,
    prefix: u8,
}

/// The shortest and longest prefixes allowed: a /16 is 65,534 addresses, a /29 leaves
/// five for VMs after the network, host and broadcast addresses.
pub const PREFIXES: std::ops::RangeInclusive<u8> = 16..=29;

impl Subnet {
    /// `address/prefix`, checked: a private range (RFC 1918), a prefix in [`PREFIXES`],
    /// and no host bits set.
    pub fn new(address: Ipv4Addr, prefix: u8) -> Result<Self, NetworkError> {
        if !PREFIXES.contains(&prefix) {
            return Err(NetworkError::Subnet(format!(
                "the prefix must be /{} to /{}",
                PREFIXES.start(),
                PREFIXES.end()
            )));
        }
        if !address.is_private() {
            return Err(NetworkError::Subnet(
                "must be in a private range (10.0.0.0/8, 172.16.0.0/12 or 192.168.0.0/16)".into(),
            ));
        }
        let subnet = Self { address, prefix };
        if subnet.network_bits() != u32::from(address) {
            return Err(NetworkError::Subnet(format!(
                "{address}/{prefix} has host bits set; the subnet is {}/{prefix}",
                Ipv4Addr::from(subnet.network_bits())
            )));
        }
        // A /16 starting in 172.16/12's tail could still leave the range at its end.
        if !Ipv4Addr::from(subnet.last()).is_private() {
            return Err(NetworkError::Subnet(
                "must lie wholly in a private range".into(),
            ));
        }
        Ok(subnet)
    }

    pub fn address(self) -> Ipv4Addr {
        self.address
    }

    pub fn prefix(self) -> u8 {
        self.prefix
    }

    fn mask(self) -> u32 {
        u32::MAX
            .checked_shl(32_u32.saturating_sub(u32::from(self.prefix)))
            .unwrap_or(0)
    }

    fn network_bits(self) -> u32 {
        u32::from(self.address) & self.mask()
    }

    fn last(self) -> u32 {
        self.network_bits() | !self.mask()
    }

    /// The host's address on the network: the first one.
    pub fn host(self) -> Ipv4Addr {
        Ipv4Addr::from(self.network_bits().saturating_add(1))
    }

    /// The last host address: where vmcraft's DHCP server answers on a bridge, so it
    /// never shares the host's address.
    pub fn last_host(self) -> Ipv4Addr {
        Ipv4Addr::from(self.last().saturating_sub(1))
    }

    /// Whether the two share any address.
    pub fn overlaps(self, other: Self) -> bool {
        self.network_bits() <= other.last() && other.network_bits() <= self.last()
    }
}

impl std::fmt::Display for Subnet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

impl std::str::FromStr for Subnet {
    type Err = NetworkError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad =
            || NetworkError::Subnet(format!("{text:?} is not a subnet such as 192.168.100.0/24"));
        if text.len() > 18 {
            return Err(bad());
        }
        let (address, prefix) = text.split_once('/').ok_or_else(bad)?;
        let address: Ipv4Addr = address.parse().map_err(|_| bad())?;
        if prefix.is_empty() || prefix.len() > 2 || !prefix.bytes().all(|b| b.is_ascii_digit()) {
            return Err(bad());
        }
        let prefix: u8 = prefix.parse().map_err(|_| bad())?;
        Self::new(address, prefix)
    }
}

impl Serialize for Subnet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Subnet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}

/// One named network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Network {
    pub name: String,
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subnet: Option<Subnet>,
    /// Whether vmcraft hands out addresses on it.
    #[serde(default)]
    pub dhcp: bool,
    /// For bridged networks, the host adapter; `None` lets vmcraft pick the one with the
    /// default route when the VM starts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_adapter: Option<String>,
}

impl Network {
    /// Every problem with this network on its own; [`Networks`] checks it against the
    /// others.
    pub fn check(&self) -> Result<(), NetworkError> {
        if !spec::is_network_name(&self.name) {
            return Err(NetworkError::Name(self.name.chars().take(64).collect()));
        }
        if RESERVED_NAMES.contains(&self.name.as_str()) {
            return Err(NetworkError::Reserved(self.name.clone()));
        }
        match (self.mode.subnet_rule(), self.subnet) {
            (Rule::Required, None) => {
                return Err(NetworkError::Invalid(format!(
                    "a {} network needs a subnet",
                    self.mode.as_str()
                )));
            }
            (Rule::Never, Some(_)) => {
                return Err(NetworkError::Invalid(
                    "a bridged network takes its addresses from the host's network, so it has no subnet"
                        .into(),
                ));
            }
            _ => {}
        }
        if self.dhcp && self.subnet.is_none() {
            return Err(NetworkError::Invalid("DHCP needs a subnet".into()));
        }
        match (&self.host_adapter, self.mode) {
            (Some(_), mode) if mode != Mode::Bridged => Err(NetworkError::Invalid(
                "only bridged networks name a host adapter".into(),
            )),
            (Some(adapter), _) if !is_adapter_name(adapter) => Err(NetworkError::Invalid(
                "the host adapter must be a name of 1 to 15 letters, digits, '.', '_' or '-'"
                    .into(),
            )),
            _ => Ok(()),
        }
    }
}

/// A Linux interface name: at most 15 bytes, no '/', no spaces or control characters.
/// Stricter than the kernel (which allows any printable byte but '/' and ':'), since the
/// name reaches other programs' command lines.
fn is_adapter_name(name: &str) -> bool {
    (1..=15).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        && name != "."
        && name != ".."
}

#[derive(Debug, thiserror::Error)]
pub enum NetworkError {
    #[error(
        "{0:?} can't name a network: use 1 to 32 lowercase letters, digits or '-', not starting with '-'"
    )]
    Name(String),
    #[error("{0:?} means something else where networks are chosen; pick another name")]
    Reserved(String),
    #[error("the subnet {0}")]
    Subnet(String),
    #[error("{0}")]
    Invalid(String),
    #[error("there is already a network named {0}")]
    Exists(String),
    #[error("there is no network named {0}")]
    NotFound(String),
    #[error("the subnet {subnet} overlaps the network {other}'s ({other_subnet})")]
    Overlaps {
        subnet: Subnet,
        other: String,
        other_subnet: Subnet,
    },
    #[error("no free /24 is left in 192.168.100.0 to 192.168.254.0; give a subnet")]
    NoFreeSubnet,
    #[error("this host has {MAX_NETWORKS} networks, the most it keeps")]
    Full,
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{path} is larger than {MAX_FILE} bytes; it was left as it is")]
    TooLarge { path: PathBuf },
    #[error("{path} can't be read ({why}); it was left as it is")]
    Unreadable { path: PathBuf, why: String },
    #[error("{}", vm_core::formats::newer(&format!("The network list ({})", path.display()), *found, NETWORKS_VERSION))]
    Newer { path: PathBuf, found: u64 },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileContents {
    version: u32,
    networks: Vec<Network>,
}

/// The host's networks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Networks {
    list: Vec<Network>,
}

impl Networks {
    /// Reads the registry at `path`; a missing file is an empty registry.
    pub fn load(path: &Path) -> Result<Self, NetworkError> {
        let io = |e: std::io::Error| NetworkError::Io {
            path: path.to_owned(),
            message: e.to_string(),
        };
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(io(e)),
        };
        let mut text = Vec::new();
        file.take(MAX_FILE.saturating_add(1))
            .read_to_end(&mut text)
            .map_err(io)?;
        if text.len() as u64 > MAX_FILE {
            return Err(NetworkError::TooLarge {
                path: path.to_owned(),
            });
        }
        let unreadable = |why: String| NetworkError::Unreadable {
            path: path.to_owned(),
            why,
        };
        let value: serde_json::Value =
            serde_json::from_slice(&text).map_err(|e| unreadable(e.to_string()))?;
        let found = value
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| unreadable("it has no version".into()))?;
        if found == 0 {
            return Err(unreadable(
                "it has version 0, which was never written".into(),
            ));
        }
        if found > u64::from(NETWORKS_VERSION) {
            return Err(NetworkError::Newer {
                path: path.to_owned(),
                found,
            });
        }
        let contents: FileContents =
            serde_json::from_value(value).map_err(|e| unreadable(e.to_string()))?;
        if contents.networks.len() > MAX_NETWORKS {
            return Err(unreadable(format!(
                "it lists more than {MAX_NETWORKS} networks"
            )));
        }
        let mut networks = Self::default();
        for network in contents.networks {
            let name = network.name.chars().take(64).collect::<String>();
            networks
                .add(network)
                .map_err(|e| unreadable(format!("network {name:?}: {e}")))?;
        }
        Ok(networks)
    }

    /// Writes the registry to `path` in one step, readable by this user only.
    pub fn save(&self, path: &Path) -> Result<(), NetworkError> {
        let io = |e: std::io::Error| NetworkError::Io {
            path: path.to_owned(),
            message: e.to_string(),
        };
        let folder = path.parent().unwrap_or(Path::new("."));
        create_private_folder(folder).map_err(io)?;
        let mut text = serde_json::to_vec_pretty(&FileContents {
            version: NETWORKS_VERSION,
            networks: self.list.clone(),
        })
        .map_err(|e| io(std::io::Error::other(e)))?;
        text.push(b'\n');
        let mut temporary = tempfile::Builder::new()
            .prefix(".networks-")
            .suffix(".tmp")
            .tempfile_in(folder)
            .map_err(io)?;
        temporary.as_file_mut().write_all(&text).map_err(io)?;
        temporary.as_file().sync_all().map_err(io)?;
        temporary.persist(path).map_err(|e| io(e.error))?;
        Ok(())
    }

    /// Changes the registry at `path`: under its lock, reads it, runs `change`, and
    /// saves the result if `change` succeeds.
    pub fn update<T>(
        path: &Path,
        change: impl FnOnce(&mut Self) -> Result<T, NetworkError>,
    ) -> Result<T, NetworkError> {
        let io = |e: std::io::Error| NetworkError::Io {
            path: path.to_owned(),
            message: e.to_string(),
        };
        let folder = path.parent().unwrap_or(Path::new("."));
        create_private_folder(folder).map_err(io)?;
        let lock_path = path.with_extension("lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(io)?;
        lock.lock().map_err(io)?;
        let mut networks = Self::load(path)?;
        let result = change(&mut networks)?;
        networks.save(path)?;
        drop(lock);
        Ok(result)
    }

    pub fn list(&self) -> &[Network] {
        &self.list
    }

    pub fn get(&self, name: &str) -> Option<&Network> {
        self.list.iter().find(|n| n.name == name)
    }

    /// Adds `network`, checked on its own and against the others.
    pub fn add(&mut self, network: Network) -> Result<(), NetworkError> {
        if self.get(&network.name).is_some() {
            return Err(NetworkError::Exists(network.name));
        }
        if self.list.len() >= MAX_NETWORKS {
            return Err(NetworkError::Full);
        }
        self.check_with_others(&network)?;
        self.list.push(network);
        Ok(())
    }

    /// Replaces the network of the same name with `network`, checked again.
    pub fn replace(&mut self, network: Network) -> Result<(), NetworkError> {
        let at = self
            .list
            .iter()
            .position(|n| n.name == network.name)
            .ok_or_else(|| NetworkError::NotFound(network.name.clone()))?;
        self.check_with_others(&network)?;
        if let Some(slot) = self.list.get_mut(at) {
            *slot = network;
        }
        Ok(())
    }

    /// Removes the network named `name`.
    pub fn remove(&mut self, name: &str) -> Result<Network, NetworkError> {
        let at = self
            .list
            .iter()
            .position(|n| n.name == name)
            .ok_or_else(|| NetworkError::NotFound(name.to_owned()))?;
        Ok(self.list.remove(at))
    }

    /// The first /24 from 192.168.100.0 up that no network uses.
    pub fn free_subnet(&self) -> Result<Subnet, NetworkError> {
        (100..=254_u8)
            .filter_map(|third| Subnet::new(Ipv4Addr::new(192, 168, third, 0), 24).ok())
            .find(|candidate| {
                !self
                    .list
                    .iter()
                    .filter_map(|n| n.subnet)
                    .any(|used| used.overlaps(*candidate))
            })
            .ok_or(NetworkError::NoFreeSubnet)
    }

    fn check_with_others(&self, network: &Network) -> Result<(), NetworkError> {
        network.check()?;
        if let Some(subnet) = network.subnet {
            for other in self.list.iter().filter(|n| n.name != network.name) {
                if let Some(other_subnet) = other.subnet
                    && subnet.overlaps(other_subnet)
                {
                    return Err(NetworkError::Overlaps {
                        subnet,
                        other: other.name.clone(),
                        other_subnet,
                    });
                }
            }
        }
        Ok(())
    }
}

/// `$XDG_CONFIG_HOME/vmcraft/networks.json`, else `~/.config/vmcraft/networks.json`;
/// `None` without either variable.
pub fn default_path(dir_name: &str) -> Option<PathBuf> {
    let absolute = |name: &str| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    let config =
        absolute("XDG_CONFIG_HOME").or_else(|| absolute("HOME").map(|h| h.join(".config")))?;
    Some(config.join(dir_name).join(NETWORKS_FILE))
}

/// Makes `folder` and its parents, the last one open to this user only.
fn create_private_folder(folder: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(folder)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::panic)]
mod tests {
    use super::*;

    fn subnet(text: &str) -> Subnet {
        text.parse().unwrap()
    }

    fn network(name: &str, mode: Mode, subnet_text: Option<&str>) -> Network {
        Network {
            name: name.into(),
            mode,
            subnet: subnet_text.map(subnet),
            dhcp: subnet_text.is_some(),
            host_adapter: None,
        }
    }

    #[test]
    fn subnets_are_private_aligned_and_sized() {
        assert_eq!(subnet("192.168.100.0/24").to_string(), "192.168.100.0/24");
        assert_eq!(subnet("10.20.0.0/16").host(), Ipv4Addr::new(10, 20, 0, 1));
        for bad in [
            "192.168.100.1/24",
            "8.8.8.0/24",
            "192.168.0.0/15",
            "192.168.0.0/30",
            "192.168.0.0",
            "192.168.0.0/",
            "192.168.0.0/+8",
            "192.168.0.0/024",
            "x/24",
            "",
            "192.168.100.0/24 ",
        ] {
            assert!(bad.parse::<Subnet>().is_err(), "{bad}");
        }
    }

    #[test]
    fn overlaps_are_found_either_way() {
        let wide = subnet("10.0.0.0/16");
        let inside = subnet("10.0.5.0/24");
        let beside = subnet("10.1.0.0/24");
        assert!(wide.overlaps(inside) && inside.overlaps(wide));
        assert!(!wide.overlaps(beside) && !beside.overlaps(wide));
    }

    #[test]
    fn each_mode_has_its_own_rules() {
        assert!(
            network("lab", Mode::Nat, Some("192.168.100.0/24"))
                .check()
                .is_ok()
        );
        assert!(
            network("lab", Mode::Nat, None).check().is_err(),
            "NAT needs a subnet"
        );
        assert!(network("lab", Mode::Private, None).check().is_ok());
        let mut bridged = network("office", Mode::Bridged, None);
        bridged.host_adapter = Some("enp3s0".into());
        assert!(bridged.check().is_ok());
        for adapter in [
            "",
            "a/b",
            "eth 0",
            "..",
            "sixteen-letters!",
            "verylongname1234",
        ] {
            bridged.host_adapter = Some(adapter.into());
            assert!(bridged.check().is_err(), "{adapter:?}");
        }
        assert!(
            network("office", Mode::Bridged, Some("192.168.1.0/24"))
                .check()
                .is_err(),
            "bridged has no subnet"
        );
        let mut no_subnet_dhcp = network("lab", Mode::Private, None);
        no_subnet_dhcp.dhcp = true;
        assert!(no_subnet_dhcp.check().is_err());
        let mut adapter_elsewhere = network("lab", Mode::HostOnly, Some("192.168.5.0/24"));
        adapter_elsewhere.host_adapter = Some("eth0".into());
        assert!(adapter_elsewhere.check().is_err());
        assert!(network("Lab", Mode::Private, None).check().is_err());
        assert!(matches!(
            network("nat", Mode::Private, None).check(),
            Err(NetworkError::Reserved(_))
        ));
    }

    #[test]
    fn names_are_unique_and_subnets_never_overlap() {
        let mut networks = Networks::default();
        networks
            .add(network("a", Mode::Nat, Some("192.168.100.0/24")))
            .unwrap();
        assert!(matches!(
            networks.add(network("a", Mode::Private, None)),
            Err(NetworkError::Exists(_))
        ));
        assert!(matches!(
            networks.add(network("b", Mode::HostOnly, Some("192.168.0.0/16"))),
            Err(NetworkError::Overlaps { .. })
        ));
        assert_eq!(networks.free_subnet().unwrap(), subnet("192.168.101.0/24"));
        // A network may keep its own subnet when it changes.
        let mut changed = network("a", Mode::Nat, Some("192.168.100.0/24"));
        changed.dhcp = false;
        networks.replace(changed).unwrap();
        assert!(!networks.get("a").unwrap().dhcp);
        assert!(networks.remove("a").is_ok());
        assert!(matches!(
            networks.remove("a"),
            Err(NetworkError::NotFound(_))
        ));
    }

    #[test]
    fn the_file_round_trips_and_bad_files_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config").join(NETWORKS_FILE);
        assert_eq!(Networks::load(&path).unwrap(), Networks::default());
        Networks::update(&path, |n| {
            n.add(network("lab", Mode::Nat, Some("192.168.100.0/24")))
        })
        .unwrap();
        let loaded = Networks::load(&path).unwrap();
        assert_eq!(loaded.list().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o077, 0, "only this user reads it");
        }
        // A failed change saves nothing.
        assert!(Networks::update(&path, |n| n.add(network("Bad", Mode::Private, None))).is_err());
        assert_eq!(Networks::load(&path).unwrap(), loaded);

        for (text, what) in [
            ("{", "not JSON"),
            (r#"{"networks": []}"#, "no version"),
            (r#"{"version": 1, "networks": [], "x": 1}"#, "unknown field"),
            (
                r#"{"version": 1, "networks": [{"name": "a", "mode": "nat"}]}"#,
                "a NAT network without a subnet",
            ),
            (
                r#"{"version": 1, "networks": [
                    {"name": "a", "mode": "private", "subnet": "10.0.0.0/16"},
                    {"name": "b", "mode": "private", "subnet": "10.0.1.0/24"}]}"#,
                "overlapping subnets",
            ),
            (
                r#"{"version": 1, "networks": [
                    {"name": "a", "mode": "private"}, {"name": "a", "mode": "private"}]}"#,
                "a name twice",
            ),
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(
                matches!(Networks::load(&path), Err(NetworkError::Unreadable { .. })),
                "{what}"
            );
            assert!(Networks::update(&path, |_| Ok(())).is_err(), "{what}");
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                text,
                "{what}: left alone"
            );
        }
        std::fs::write(&path, r#"{"version": 9, "networks": []}"#).unwrap();
        assert!(matches!(
            Networks::load(&path),
            Err(NetworkError::Newer { .. })
        ));
        std::fs::write(&path, vec![b' '; (MAX_FILE + 1) as usize]).unwrap();
        assert!(matches!(
            Networks::load(&path),
            Err(NetworkError::TooLarge { .. })
        ));
    }

    #[test]
    fn modes_map_to_attachments_and_back() {
        for mode in Mode::ALL {
            assert_eq!(Mode::parse(mode.as_str()), Some(mode));
            let attachment = mode.attachment("lab".into());
            assert_eq!(Mode::of(&attachment), Some((mode, "lab")));
        }
        assert_eq!(Mode::of(&NetworkAttachment::Nat { forwards: vec![] }), None);
        assert_eq!(Mode::parse("nat-network"), None);
    }
}
