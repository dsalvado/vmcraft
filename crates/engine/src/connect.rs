//! Connect now: how to reach a running VM, and the command that does it.
//!
//! - The way in is chosen from `vm.addresses`' report ([`choose`]): an address on a
//!   host-only or NAT network (the host is on those), else a port forward on the VM's
//!   own NAT, else a forward to make on demand. Bridged (macvtap) and private networks
//!   don't include this host, so they are never chosen.
//! - Before anything is opened, the port must answer ([`answers`]); for SSH that means
//!   an SSH banner, since QEMU's NAT accepts a forwarded connection even when nothing
//!   listens in the guest.
//! - For a VM with a cloud-init seed, the user's key goes from the keyring into
//!   vmcraft's own `ssh-agent` with a short lifetime ([`load_key`]), never into a file,
//!   and the guest's host key is pinned under an alias (`vmcraft-<id>`) in a
//!   known-hosts file of vmcraft's, checked strictly. Other VMs are left to the user's
//!   own SSH setup, where `ssh` asks about an unknown host key as usual: never accepted
//!   unseen.
//! - The terminal or RDP client is opened only when asked ([`terminal_command`]);
//!   programmatic calls get the command instead.

use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::host::Host;

pub const SSH_PORT: u16 = 22;
pub const RDP_PORT: u16 = 3389;
/// How long the user's key stays in vmcraft's `ssh-agent`: long enough to log in.
pub const KEY_LIFETIME: Duration = Duration::from_secs(300);
/// How long the port check waits.
const ANSWER_WAIT: Duration = Duration::from_secs(3);
/// vmcraft's `ssh-agent` socket and process id, in the runtime folder.
pub const AGENT_SOCKET: &str = "ssh-agent.sock";
pub const AGENT_PID: &str = "ssh-agent.pid";

#[derive(Debug, thiserror::Error)]
pub enum ConnectError {
    #[error("{0} is not installed")]
    Missing(&'static str),
    #[error("ssh-agent: {0}")]
    Agent(String),
    #[error(transparent)]
    CloudInit(#[from] crate::cloud_init::CloudInitError),
    #[error("{path}: {message}")]
    Io { path: PathBuf, message: String },
    #[error("{0} can't be used in an ssh option")]
    Path(PathBuf),
}

/// The way into the VM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// An address the host reaches directly.
    Address { adapter: String, address: IpAddr },
    /// A port forward on the VM's own NAT.
    Forward {
        adapter: String,
        host: IpAddr,
        port: u16,
    },
    /// The VM's own NAT, with no forward to the port yet.
    NeedsForward { adapter: String },
    /// No way in yet.
    Waiting { hint: String },
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// The way in to `guest_port` from `vm.addresses`' `report`, through adapter `only`
/// when given.
pub fn choose(report: &Value, only: Option<&str>, guest_port: u16) -> Choice {
    let empty = Vec::new();
    let adapters: Vec<&Value> = report
        .get("adapters")
        .and_then(Value::as_array)
        .unwrap_or(&empty)
        .iter()
        .filter(|a| only.is_none_or(|id| text(a, "adapter") == id))
        .collect();
    if adapters.is_empty() {
        return Choice::Waiting {
            hint: match only {
                Some(id) => format!("The VM has no adapter {id}."),
                None => "The VM has no network adapter.".to_owned(),
            },
        };
    }
    // An address on a network the host is on, IPv4 first.
    for adapter in &adapters {
        if !matches!(text(adapter, "mode"), "host-only" | "nat-network")
            || text(adapter, "state") != "ok"
        {
            continue;
        }
        let found: Vec<IpAddr> = adapter
            .get("addresses")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .filter_map(|a| text(a, "address").parse().ok())
            .collect();
        if let Some(address) = found.iter().find(|a| a.is_ipv4()).or_else(|| found.first()) {
            return Choice::Address {
                adapter: text(adapter, "adapter").to_owned(),
                address: *address,
            };
        }
    }
    // A forward on the VM's own NAT.
    for adapter in &adapters {
        if text(adapter, "mode") != "nat" || text(adapter, "state") != "forwarded" {
            continue;
        }
        let forward = adapter
            .get("forwards")
            .and_then(Value::as_array)
            .unwrap_or(&empty)
            .iter()
            .find(|f| {
                text(f, "protocol") == "tcp"
                    && f.get("guest_port").and_then(Value::as_u64) == Some(u64::from(guest_port))
            });
        if let Some(forward) = forward {
            let host = match text(forward, "host") {
                "localhost" => IpAddr::V4(Ipv4Addr::LOCALHOST),
                other => other.parse().unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST)),
            };
            let port = forward
                .get("port")
                .and_then(Value::as_u64)
                .and_then(|p| u16::try_from(p).ok());
            if let Some(port) = port {
                return Choice::Forward {
                    adapter: text(adapter, "adapter").to_owned(),
                    host,
                    port,
                };
            }
        }
    }
    if let Some(adapter) = adapters
        .iter()
        .find(|a| text(a, "mode") == "nat" && text(a, "state") == "forwarded")
    {
        return Choice::NeedsForward {
            adapter: text(adapter, "adapter").to_owned(),
        };
    }
    let hint = adapters
        .iter()
        .find_map(|a| match text(a, "mode") {
            "bridged" => Some("This computer can't reach VMs on a bridged network: their adapter shares the host's, which doesn't pass traffic between them. Connect from another computer on that network, or add a host-only or NAT adapter.".to_owned()),
            "private" => Some("Private networks don't include this computer. Add a host-only or NAT adapter to connect from here.".to_owned()),
            _ => a.get("hint").and_then(Value::as_str).map(str::to_owned),
        })
        .unwrap_or_else(|| "Waiting for address.".to_owned());
    Choice::Waiting { hint }
}

/// What a guest's server must answer with to count as up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Probe {
    /// An SSH server's banner (`SSH-`).
    Ssh,
    /// A Remote Desktop server's X.224 Connection Confirm to a Connection Request.
    Rdp,
}

/// RDP's first message, from the published protocol ([MS-RDPBCGR] 2.2.1.1): a TPKT
/// header (version 3, 19 bytes), an X.224 Connection Request, and an RDP negotiation
/// request asking for TLS or CredSSP. It carries nothing of the user's.
const RDP_CONNECTION_REQUEST: [u8; 19] = [
    0x03, 0x00, 0x00, 0x13, // TPKT
    0x0e, 0xe0, 0x00, 0x00, 0x00, 0x00, 0x00, // X.224 Connection Request
    0x01, 0x00, 0x08, 0x00, 0x03, 0x00, 0x00, 0x00, // RDP_NEG_REQ
];

/// Whether a server answers on `address` as `probe` says. A TCP connection alone isn't
/// enough: on the VM's own NAT, QEMU accepts it on the host even while nothing in the
/// guest listens, then closes it.
pub fn answers(address: SocketAddr, probe: Probe) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&address, ANSWER_WAIT) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(ANSWER_WAIT));
    let _ = stream.set_write_timeout(Some(ANSWER_WAIT));
    match probe {
        Probe::Ssh => {
            let mut banner = [0_u8; 4];
            stream.read_exact(&mut banner).is_ok() && &banner == b"SSH-"
        }
        Probe::Rdp => {
            if stream.write_all(&RDP_CONNECTION_REQUEST).is_err() {
                return false;
            }
            // A TPKT header, then the X.224 header's length and the Connection
            // Confirm code (0xd0 in the high half).
            let mut reply = [0_u8; 6];
            stream.read_exact(&mut reply).is_ok()
                && reply[..2] == [0x03, 0x00]
                && reply[5] & 0xf0 == 0xd0
        }
    }
}

/// A free TCP port on 127.0.0.1, for a forward made on demand.
pub fn free_port() -> Option<u16> {
    std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .and_then(|listener| listener.local_addr())
        .ok()
        .map(|address| address.port())
}

/// A path as an ssh option value: quoted, with `%` doubled (ssh expands `%` tokens).
fn option_path(path: &Path) -> Result<String, ConnectError> {
    match path.to_str() {
        Some(text) if !text.contains('"') && !text.chars().any(char::is_control) => {
            Ok(format!("\"{}\"", text.replace('%', "%%")))
        }
        _ => Err(ConnectError::Path(path.to_owned())),
    }
}

/// What the ssh command needs for a VM with a seed: vmcraft's agent and the pinned host
/// key.
#[derive(Debug, Clone)]
pub struct Pinned {
    pub agent: PathBuf,
    pub known_hosts: PathBuf,
    pub alias: String,
}

/// The `ssh` command to `user` on `host:port`.
pub fn ssh_args(
    user: Option<&str>,
    host: IpAddr,
    port: u16,
    pinned: Option<&Pinned>,
) -> Result<Vec<String>, ConnectError> {
    let mut args = vec!["ssh".to_owned()];
    if let Some(pinned) = pinned {
        for option in [
            format!("IdentityAgent={}", option_path(&pinned.agent)?),
            format!("UserKnownHostsFile={}", option_path(&pinned.known_hosts)?),
            format!("HostKeyAlias={}", pinned.alias),
            "StrictHostKeyChecking=yes".to_owned(),
        ] {
            args.push("-o".to_owned());
            args.push(option);
        }
    }
    if port != SSH_PORT {
        args.push("-p".to_owned());
        args.push(port.to_string());
    }
    if let Some(user) = user {
        args.push("-l".to_owned());
        args.push(user.to_owned());
    }
    args.push(host.to_string());
    Ok(args)
}

/// RDP clients this connects with, by program name, most capable first.
const RDP_CLIENTS: &[&str] = &["xfreerdp3", "xfreerdp", "remmina"];

/// The RDP client's command to `host:port` as `user` (when known), if one is
/// installed. The password is never on the command line, where other processes could
/// read it: the client asks for it.
pub fn rdp_args(host: IpAddr, port: u16, user: Option<&str>) -> Option<Vec<String>> {
    let client = RDP_CLIENTS
        .iter()
        .find(|name| crate::host::find_program(name).is_some())?;
    Some(rdp_command(client, host, port, user))
}

/// [`rdp_args`] for `client`, one of [`RDP_CLIENTS`]. `user` is a Windows account
/// name ([`unattend::valid_user`]); another is left out.
pub fn rdp_command(client: &str, host: IpAddr, port: u16, user: Option<&str>) -> Vec<String> {
    let target = match host {
        IpAddr::V4(v4) => format!("{v4}:{port}"),
        IpAddr::V6(v6) => format!("[{v6}]:{port}"),
    };
    let user = user.filter(|user| unattend::valid_user(user));
    match client {
        "remmina" => vec![
            "remmina".to_owned(),
            "-c".to_owned(),
            match user {
                Some(user) => format!("rdp://{user}@{target}"),
                None => format!("rdp://{target}"),
            },
        ],
        name => {
            let mut args = vec![name.to_owned(), format!("/v:{target}")];
            if let Some(user) = user {
                args.push(format!("/u:{user}"));
            }
            args
        }
    }
}

/// Terminals, by program name, with the arguments that come before the command.
const TERMINALS: &[(&str, &[&str])] = &[
    ("gnome-terminal", &["--"]),
    ("ptyxis", &["--"]),
    ("kgx", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("foot", &[]),
    ("wezterm", &["start", "--"]),
    ("x-terminal-emulator", &["-e"]),
    ("xterm", &["-e"]),
];

/// The command that opens `args` in terminal `terminal` (one of [`TERMINALS`]).
pub fn terminal_command(terminal: &str, program: &Path, args: &[String]) -> Vec<OsString> {
    let before = TERMINALS
        .iter()
        .find(|(name, _)| *name == terminal)
        .map_or(&["-e"][..], |(_, before)| before);
    let mut command = vec![program.as_os_str().to_owned()];
    command.extend(before.iter().map(OsString::from));
    command.extend(args.iter().map(OsString::from));
    command
}

/// The first installed terminal.
pub fn find_terminal() -> Option<(&'static str, PathBuf)> {
    TERMINALS
        .iter()
        .find_map(|(name, _)| crate::host::find_program(name).map(|path| (*name, path)))
}

/// Starts `command` on its own and doesn't wait for it; a thread reaps it.
pub fn spawn_detached(command: &[OsString]) -> Result<(), ConnectError> {
    let Some((program, args)) = command.split_first() else {
        return Err(ConnectError::Missing("a program"));
    };
    let mut child = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| ConnectError::Io {
            path: PathBuf::from(program),
            message: e.to_string(),
        })?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

/// One command line a person can paste: each argument quoted for the shell if needed.
pub fn shell_line(args: &[String]) -> String {
    args.iter()
        .map(|arg| {
            if !arg.is_empty()
                && arg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"@%+=:,./-_[]".contains(&b))
            {
                arg.clone()
            } else {
                format!("'{}'", arg.replace('\'', r"'\''"))
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Writes the known-hosts file for VM `id` with its `host_key` under `alias`, in a
/// private folder of the runtime folder; returns its path.
pub fn write_known_hosts(
    host: &Host,
    alias: &str,
    host_key: &str,
) -> Result<PathBuf, ConnectError> {
    let dir = host.runtime_root.join("connect");
    let io = |path: &Path, e: &std::io::Error| ConnectError::Io {
        path: path.to_owned(),
        message: e.to_string(),
    };
    crate::host::ensure_private_dir(&host.runtime_root).map_err(|e| io(&host.runtime_root, &e))?;
    crate::host::ensure_private_dir(&dir).map_err(|e| io(&dir, &e))?;
    let path = dir.join(format!("{alias}.known_hosts"));
    std::fs::write(&path, format!("{alias} {host_key}\n")).map_err(|e| io(&path, &e))?;
    Ok(path)
}

/// Whether vmcraft's agent answers on `socket`.
fn agent_alive(ssh_add: &Path, socket: &Path) -> bool {
    // `ssh-add -l` exits 0 (keys) or 1 (none) when it reached the agent, 2 when not.
    Command::new(ssh_add)
        .arg("-l")
        .env("SSH_AUTH_SOCK", socket)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| matches!(status.code(), Some(0 | 1)))
}

/// vmcraft's `ssh-agent`, started when it isn't running: its socket is in the private
/// runtime folder, and every key it holds expires after [`KEY_LIFETIME`].
pub fn ensure_agent(host: &Host) -> Result<PathBuf, ConnectError> {
    let ssh_agent =
        crate::host::find_program("ssh-agent").ok_or(ConnectError::Missing("ssh-agent"))?;
    let ssh_add = crate::host::find_program("ssh-add").ok_or(ConnectError::Missing("ssh-add"))?;
    let root = &host.runtime_root;
    crate::host::ensure_private_dir(root).map_err(|e| ConnectError::Io {
        path: root.clone(),
        message: e.to_string(),
    })?;
    let socket = root.join(AGENT_SOCKET);
    if agent_alive(&ssh_add, &socket) {
        return Ok(socket);
    }
    // A socket left by an agent that has gone.
    let _ = std::fs::remove_file(&socket);
    let output = Command::new(ssh_agent)
        .arg("-s")
        .arg("-a")
        .arg(&socket)
        .arg("-t")
        .arg(KEY_LIFETIME.as_secs().to_string())
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .map_err(|e| ConnectError::Agent(e.to_string()))?;
    if !output.status.success() {
        return Err(ConnectError::Agent(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }
    // `SSH_AGENT_PID=1234; export SSH_AGENT_PID;`: kept so tests can stop it.
    let said = String::from_utf8_lossy(&output.stdout);
    if let Some(pid) = said
        .split(';')
        .find_map(|part| part.trim().strip_prefix("SSH_AGENT_PID="))
        .filter(|pid| pid.bytes().all(|b| b.is_ascii_digit()))
    {
        let _ = std::fs::write(root.join(AGENT_PID), pid);
    }
    Ok(socket)
}

/// Puts the user's key (from the keyring) into vmcraft's agent on `socket` for
/// [`KEY_LIFETIME`]. The key goes through a pipe, never a file.
pub fn load_key(host: &Host, socket: &Path) -> Result<(), ConnectError> {
    let ssh_add = crate::host::find_program("ssh-add").ok_or(ConnectError::Missing("ssh-add"))?;
    let key = crate::cloud_init::user_private_key(host)?;
    let mut child = Command::new(ssh_add)
        .arg("-q")
        .arg("-t")
        .arg(KEY_LIFETIME.as_secs().to_string())
        .arg("-")
        .env("SSH_AUTH_SOCK", socket)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| ConnectError::Agent(e.to_string()))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(key.as_bytes())
            .map_err(|e| ConnectError::Agent(e.to_string()))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|e| ConnectError::Agent(e.to_string()))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(ConnectError::Agent(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use serde_json::json;

    use super::*;

    fn report(adapters: Value) -> Value {
        json!({"running": true, "adapters": adapters})
    }

    #[test]
    fn remote_desktop_names_the_account_never_the_password() {
        let host = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        assert_eq!(
            rdp_command("xfreerdp3", host, 3389, Some("tester")),
            ["xfreerdp3", "/v:127.0.0.1:3389", "/u:tester"]
        );
        assert_eq!(
            rdp_command("remmina", host, 3390, Some("tester")),
            ["remmina", "-c", "rdp://tester@127.0.0.1:3390"]
        );
        assert_eq!(
            rdp_command("xfreerdp", "::1".parse().unwrap(), 3389, None),
            ["xfreerdp", "/v:[::1]:3389"]
        );
        // A name that isn't a Windows account's is left out.
        assert_eq!(
            rdp_command("xfreerdp", host, 3389, Some("a b /p:x")),
            ["xfreerdp", "/v:127.0.0.1:3389"]
        );
    }

    #[test]
    fn a_host_only_address_comes_first_ipv4_preferred() {
        let r = report(json!([
            {"adapter": "net0", "mode": "nat", "state": "forwarded",
             "forwards": [{"protocol": "tcp", "host": "localhost", "port": 2222, "guest_port": 22}]},
            {"adapter": "net1", "mode": "host-only", "state": "ok",
             "addresses": [{"address": "fd00::5"}, {"address": "10.43.0.5"}]},
        ]));
        assert_eq!(
            choose(&r, None, 22),
            Choice::Address {
                adapter: "net1".into(),
                address: "10.43.0.5".parse().unwrap()
            }
        );
        assert_eq!(
            choose(&r, Some("net0"), 22),
            Choice::Forward {
                adapter: "net0".into(),
                host: "127.0.0.1".parse().unwrap(),
                port: 2222
            }
        );
        assert_eq!(
            choose(&r, Some("net0"), 3389),
            Choice::NeedsForward {
                adapter: "net0".into()
            }
        );
    }

    #[test]
    fn networks_without_this_host_are_never_chosen() {
        let r = report(json!([
            {"adapter": "net0", "mode": "bridged", "state": "ok",
             "addresses": [{"address": "192.168.1.20"}]},
            {"adapter": "net1", "mode": "private", "state": "ok",
             "addresses": [{"address": "10.50.0.2"}]},
        ]));
        let Choice::Waiting { hint } = choose(&r, None, 22) else {
            panic!("chosen");
        };
        assert!(hint.contains("bridged"), "{hint}");
        let waiting = report(json!([{"adapter": "net0", "mode": "host-only",
                                     "state": "waiting", "hint": "Waiting for address: x"}]));
        assert_eq!(
            choose(&waiting, None, 22),
            Choice::Waiting {
                hint: "Waiting for address: x".into()
            }
        );
        assert!(
            matches!(choose(&waiting, Some("net9"), 22), Choice::Waiting { hint } if hint.contains("net9"))
        );
    }

    #[test]
    fn the_ssh_command_pins_the_host_key() {
        let pinned = Pinned {
            agent: "/run/user/1000/vmcraft/ssh-agent.sock".into(),
            known_hosts: "/run/user/1000/vmcraft/connect/vmcraft-x.known_hosts".into(),
            alias: "vmcraft-x".into(),
        };
        let args = ssh_args(
            Some("dsal"),
            "127.0.0.1".parse().unwrap(),
            2222,
            Some(&pinned),
        )
        .unwrap();
        assert_eq!(
            shell_line(&args),
            "ssh -o 'IdentityAgent=\"/run/user/1000/vmcraft/ssh-agent.sock\"' \
             -o 'UserKnownHostsFile=\"/run/user/1000/vmcraft/connect/vmcraft-x.known_hosts\"' \
             -o HostKeyAlias=vmcraft-x -o StrictHostKeyChecking=yes -p 2222 -l dsal 127.0.0.1"
        );
        let plain = ssh_args(None, "fd00::5".parse().unwrap(), 22, None).unwrap();
        assert_eq!(plain, ["ssh", "fd00::5"]);
        let odd = Pinned {
            agent: "/tmp/a\"b".into(),
            ..pinned
        };
        assert!(ssh_args(None, "10.0.0.1".parse().unwrap(), 22, Some(&odd)).is_err());
        assert_eq!(option_path(Path::new("/x/100%")).unwrap(), "\"/x/100%%\"");
    }

    #[test]
    fn terminals_get_the_command_after_their_own_flag() {
        let args = vec!["ssh".to_owned(), "10.0.0.5".to_owned()];
        let gnome = terminal_command(
            "gnome-terminal",
            Path::new("/usr/bin/gnome-terminal"),
            &args,
        );
        assert_eq!(gnome, ["/usr/bin/gnome-terminal", "--", "ssh", "10.0.0.5"]);
        let kitty = terminal_command("kitty", Path::new("/usr/bin/kitty"), &args);
        assert_eq!(kitty, ["/usr/bin/kitty", "ssh", "10.0.0.5"]);
        assert_eq!(
            shell_line(&["echo".into(), "it's".into(), String::new()]),
            "echo 'it'\\''s' ''"
        );
    }

    #[test]
    fn a_port_answers_only_with_an_ssh_banner() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            for banner in [&b"SSH-2.0-test\r\n"[..], b"HTTP/1.1"] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.write_all(banner).unwrap();
            }
        });
        assert!(answers(address, Probe::Ssh));
        assert!(!answers(address, Probe::Ssh));
        server.join().unwrap();
        // Nothing listening any more.
        assert!(!answers(address, Probe::Rdp));
    }

    #[test]
    fn remote_desktop_answers_only_with_a_connection_confirm() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            // An RDP server's Connection Confirm with a negotiation response (TLS).
            let confirm: &[u8] = &[
                0x03, 0x00, 0x00, 0x13, 0x0e, 0xd0, 0x00, 0x00, 0x12, 0x34, 0x00, 0x02, 0x1f, 0x08,
                0x00, 0x01, 0x00, 0x00, 0x00,
            ];
            let mut asked = Vec::new();
            for reply in [confirm, &b"SSH-2.0-test\r\n"[..], b""] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut request = [0_u8; 19];
                stream.read_exact(&mut request).unwrap();
                asked.push(request);
                // The last one accepts and closes, as QEMU's NAT does with nothing
                // listening in the guest.
                stream.write_all(reply).unwrap();
            }
            asked
        });
        assert!(answers(address, Probe::Rdp));
        assert!(!answers(address, Probe::Rdp), "another protocol");
        assert!(!answers(address, Probe::Rdp), "accepted, then closed");
        for request in server.join().unwrap() {
            assert_eq!(request, RDP_CONNECTION_REQUEST);
        }
    }
}
