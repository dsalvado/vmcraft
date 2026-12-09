//! The helper over its socket, and its real steps inside a throwaway user and network
//! namespace (never on the host's own network).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::os::unix::net::UnixListener;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use netd::system::{Program, Runner, SystemRunner};
use netd::{Action, Authority, Client, ClientError, Peer, Request, Service};
use serde_json::json;
use tempfile::TempDir;

struct Allow(Vec<Action>);

impl Authority for Allow {
    fn allows(&self, _: &Peer, action: Action) -> Result<bool, String> {
        Ok(self.0.contains(&action))
    }
}

/// Runs nothing; every step succeeds.
struct Nothing;

impl Runner for Nothing {
    fn run(&self, _: Program, _: &[String]) -> Result<String, String> {
        Ok(String::new())
    }

    fn run_input(&self, _: Program, _: &[String], _: &str) -> Result<String, String> {
        Ok(String::new())
    }
}

/// Serves `service` on a socket in `dir` until the returned flag is set.
fn serve(dir: &Path, service: Service) -> (std::path::PathBuf, Arc<AtomicBool>) {
    let socket = dir.join("netd.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stop);
    let service = Arc::new(service);
    std::thread::spawn(move || netd::server::serve(&listener, &service, Path::new("/proc"), &flag));
    (socket, stop)
}

#[test]
fn requests_and_refusals_travel_over_the_socket() {
    let dir = TempDir::new().unwrap();
    let service = Service::new(
        Box::new(Nothing),
        Box::new(Allow(vec![Action::Attach])),
        dir.path(),
    );
    let (socket, stop) = serve(dir.path(), service);
    let mut client = Client::connect(&socket).unwrap();

    let hello = client.call(&Request::Hello).unwrap();
    assert_eq!(hello["helper"], "vmcraft-netd");
    assert_eq!(hello["protocol"], 2);
    let made = client
        .call(&Request::TapCreate {
            name: "vmct-x".into(),
            bridge: None,
        })
        .unwrap();
    // The owner is whoever is on the other end of the socket: this test.
    assert_eq!(made["owner"], json!(nix::unistd::getuid().as_raw()));
    assert!(matches!(
        client.call(&Request::NatEnable {
            name: "vmcb-x".into()
        }),
        Err(ClientError::Denied(_))
    ));
    assert!(matches!(
        client.call(&Request::BridgeDelete {
            name: "eth0".into()
        }),
        Err(ClientError::Invalid(_))
    ));
    stop.store(true, Ordering::SeqCst);
}

#[test]
fn garbage_and_long_lines_get_answers_not_crashes() {
    use std::io::{BufRead, BufReader, Write};
    let dir = TempDir::new().unwrap();
    let service = Service::new(Box::new(Nothing), Box::new(Allow(vec![])), dir.path());
    let (socket, stop) = serve(dir.path(), service);
    let mut stream = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    for line in [
        "not json",
        "{\"op\":\"tap.create\",\"name\":\"vmct-0\",\"user\":0}",
        "[]",
    ] {
        stream.write_all(format!("{line}\n").as_bytes()).unwrap();
        let mut reply = String::new();
        reader.read_line(&mut reply).unwrap();
        assert!(reply.contains("\"status\":\"invalid\""), "{reply}");
    }
    stream.write_all(&vec![b'x'; 10_000]).unwrap();
    let mut reply = String::new();
    reader.read_line(&mut reply).unwrap();
    assert!(reply.contains("too long"), "{reply}");
    stop.store(true, Ordering::SeqCst);
}

const IN_NAMESPACE: &str = "NETD_TEST_IN_NAMESPACE";

/// Runs `test` of this binary again inside new user, mount and network namespaces, as
/// "root" there, with a sysfs that shows the new namespace's interfaces.
fn in_namespace(test: &str) {
    let exe = std::env::current_exe().unwrap();
    let status = Command::new("unshare")
        .args(["--user", "--map-root-user", "--net", "--mount", "--"])
        .args(["sh", "-c", "mount -t sysfs none /sys && exec \"$0\" \"$@\""])
        .arg(&exe)
        .args([
            "--exact",
            test,
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(IN_NAMESPACE, "1")
        .status()
        .unwrap();
    assert!(status.success(), "the test failed inside the namespace");
}

fn ip_json(args: &[&str]) -> serde_json::Value {
    let mut all = vec!["-j".to_owned()];
    all.extend(args.iter().map(|a| (*a).to_owned()));
    serde_json::from_str(&SystemRunner.run(Program::Ip, &all).unwrap()).unwrap()
}

#[test]
#[ignore = "needs unshare, ip and nft; makes interfaces in its own namespace"]
fn real_bridges_taps_and_tables_in_a_namespace() {
    if std::env::var_os(IN_NAMESPACE).is_none() {
        return in_namespace("real_bridges_taps_and_tables_in_a_namespace");
    }
    let service = Service::new(
        Box::new(SystemRunner),
        Box::new(Allow(Action::ALL.to_vec())),
        "/sys",
    );
    let dir = TempDir::new().unwrap();
    let (socket, stop) = serve(dir.path(), service);
    let mut client = Client::connect(&socket).unwrap();

    client
        .call(&Request::BridgeCreate {
            name: "vmcbr-t".into(),
            address: Some("10.77.0.1/24".into()),
        })
        .unwrap();
    client
        .call(&Request::TapCreate {
            name: "vmct-t".into(),
            bridge: Some("vmcbr-t".into()),
        })
        .unwrap();
    let listed = client.call(&Request::List).unwrap();
    assert_eq!(
        listed["interfaces"],
        json!([
            {"name": "vmcbr-t", "kind": "bridge", "nat": false},
            {"name": "vmct-t", "kind": "tap", "owner": 0}
        ])
    );
    let bridge = ip_json(&["addr", "show", "dev", "vmcbr-t"]);
    assert_eq!(bridge[0]["addr_info"][0]["local"], "10.77.0.1");
    let tap = ip_json(&["link", "show", "dev", "vmct-t"]);
    assert_eq!(tap[0]["master"], "vmcbr-t");

    // A second bridge of the same name fails cleanly; a bad step leaves nothing.
    assert!(matches!(
        client.call(&Request::BridgeCreate {
            name: "vmcbr-t".into(),
            address: None
        }),
        Err(ClientError::Failed(_))
    ));

    // Shared NAT: the table the real nft loaded, and forwarding on (in this
    // namespace only).
    let shared = client
        .call(&Request::NatEnable {
            name: "vmcbr-t".into(),
        })
        .unwrap();
    assert_eq!(shared["blocked_by"], json!([]));
    let table = SystemRunner
        .run(
            Program::Nft,
            &[
                "list".into(),
                "table".into(),
                "inet".into(),
                "vmcraft".into(),
            ],
        )
        .unwrap();
    assert!(
        table.contains("ip saddr 10.77.0.0/24 oifname != \"vmcbr-t\" masquerade"),
        "{table}"
    );
    assert_eq!(
        std::fs::read_to_string("/proc/sys/net/ipv4/ip_forward")
            .unwrap()
            .trim(),
        "1"
    );
    assert_eq!(
        client.call(&Request::List).unwrap()["interfaces"][0]["nat"],
        true
    );
    // Loading it again replaces it rather than adding to it.
    client
        .call(&Request::NatEnable {
            name: "vmcbr-t".into(),
        })
        .unwrap();
    let again = SystemRunner
        .run(
            Program::Nft,
            &[
                "list".into(),
                "table".into(),
                "inet".into(),
                "vmcraft".into(),
            ],
        )
        .unwrap();
    assert_eq!(again, table);
    // Another firewall dropping forwarded traffic is reported.
    let other = "table ip filter {\n chain FORWARD {\n type filter hook forward priority 0; policy drop;\n }\n}\n";
    SystemRunner
        .run_input(Program::Nft, &["-f".into(), "-".into()], other)
        .unwrap();
    let shared = client
        .call(&Request::NatEnable {
            name: "vmcbr-t".into(),
        })
        .unwrap();
    assert_eq!(shared["blocked_by"], json!(["ip filter FORWARD"]));
    client
        .call(&Request::NatDisable {
            name: "vmcbr-t".into(),
        })
        .unwrap();
    let tables = SystemRunner
        .run(Program::Nft, &["list".into(), "tables".into()])
        .unwrap();
    assert!(!tables.contains("vmcraft"), "{tables}");

    client
        .call(&Request::TapDelete {
            name: "vmct-t".into(),
        })
        .unwrap();
    client
        .call(&Request::BridgeDelete {
            name: "vmcbr-t".into(),
        })
        .unwrap();
    assert_eq!(
        client.call(&Request::List).unwrap()["interfaces"],
        json!([])
    );
    stop.store(true, Ordering::SeqCst);
}
