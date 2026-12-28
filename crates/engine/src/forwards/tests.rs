#![allow(clippy::unwrap_used, clippy::panic)]

use super::*;

/// 127.0.0.2 stands for a guest: the lookup itself never gives a loopback address, so
/// these tests carry connections to a listener directly and check the lookup apart.
fn guest(leases: PathBuf) -> Guest {
    Guest {
        mac: "52:54:00:00:00:01".into(),
        subnet: "10.9.0.0/24".parse().unwrap(),
        leases,
    }
}

fn lease(ip: &str, expires: u64) -> dhcp::LeaseRecord {
    dhcp::LeaseRecord {
        mac: "52:54:00:00:00:01".into(),
        ip: ip.parse().unwrap(),
        expires,
        bound: true,
    }
}

fn free_port() -> u16 {
    TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

fn forward(protocol: Protocol, host_port: u16) -> PortForward {
    PortForward {
        protocol,
        host_address: IpAddr::V4(Ipv4Addr::LOCALHOST),
        host_port,
        guest_port: 22,
    }
}

#[test]
fn the_guest_is_found_by_its_lease_and_only_where_vms_are() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("lab.json");
    let guest = guest(path.clone());
    assert_eq!(guest.address(), None);
    switch::save_leases(&path, &[lease("10.9.0.7", u64::MAX)]).unwrap();
    assert_eq!(guest.address(), Some(Ipv4Addr::new(10, 9, 0, 7)));
    // Run out, or never a VM's: the host's, the DHCP server's, another network's.
    for (ip, expires) in [
        ("10.9.0.7", 1),
        ("10.9.0.1", u64::MAX),
        ("10.9.0.254", u64::MAX),
        ("10.9.0.255", u64::MAX),
        ("192.168.1.1", u64::MAX),
        ("127.0.0.1", u64::MAX),
    ] {
        switch::save_leases(&path, &[lease(ip, expires)]).unwrap();
        assert_eq!(guest.address(), None, "{ip}");
    }
}

#[test]
fn both_directions_are_carried_and_each_end_passed_on() {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let entry = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut client = TcpStream::connect(entry.local_addr().unwrap()).unwrap();
    let (inside, _) = entry.accept().unwrap();
    let outside = TcpStream::connect(server.local_addr().unwrap()).unwrap();
    let (mut service, _) = server.accept().unwrap();
    let joined = std::thread::spawn(move || {
        join(inside, outside, &Open::default(), &AtomicBool::new(false))
    });
    let sent = vec![7_u8; 1 << 20];
    let copy = sent.clone();
    let writer = std::thread::spawn(move || {
        client.write_all(&copy).unwrap();
        client.shutdown(Shutdown::Write).unwrap();
        let mut answer = String::new();
        client.read_to_string(&mut answer).unwrap();
        answer
    });
    let mut got = Vec::new();
    // The client's end reaches the service, which still answers after it.
    service.read_to_end(&mut got).unwrap();
    assert!(got == sent);
    service.write_all(b"done").unwrap();
    drop(service);
    assert_eq!(writer.join().unwrap(), "done");
    joined.join().unwrap().unwrap();
}

#[test]
fn ports_are_taken_and_given_back() {
    let dir = tempfile::TempDir::new().unwrap();
    let guest = guest(dir.path().join("lab.json"));
    let port = free_port();
    for protocol in [Protocol::Tcp, Protocol::Udp] {
        let mut first = Forwards::default();
        assert!(first.is_empty());
        first.add(forward(protocol, port), guest.clone()).unwrap();
        let mut second = Forwards::default();
        let why = second
            .add(forward(protocol, port), guest.clone())
            .unwrap_err();
        assert!(why.contains(&port.to_string()), "{why}");
        // A guest without an address yet: the connection ends, nothing hangs.
        if matches!(protocol, Protocol::Tcp) {
            let mut client = TcpStream::connect(("127.0.0.1", port)).unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
        }
        drop(first);
        second.add(forward(protocol, port), guest.clone()).unwrap();
    }
}
