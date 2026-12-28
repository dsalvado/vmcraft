#![allow(clippy::unwrap_used)]

use super::*;

const ROUTES: &str = "Iface\tDestination\tGateway \tFlags\tRefCnt\tUse\tMetric\tMask\t\tMTU\tWindow\tIRTT\n\
    wlp2s0\t00000000\t0164A8C0\t0003\t0\t0\t600\t00000000\t0\t0\t0\n\
    wlp2s0\t0064A8C0\t00000000\t0001\t0\t0\t600\t00FFFFFF\t0\t0\t0\n\
    vmcb-1\t0065A8C0\t00000000\t0001\t0\t0\t0\t00FFFFFF\t0\t0\t0\n";

fn subnet(text: &str) -> Subnet {
    text.parse().unwrap()
}

#[test]
fn a_subnet_the_computer_is_on_is_never_picked() {
    let taken = host_networks(ROUTES);
    // Its own bridge and the default route aren't networks it is on.
    assert_eq!(taken, [(0xc0a8_6400, 0xffff_ff00)]);
    assert!(overlaps(subnet("192.168.100.0/24"), &taken));
    assert!(overlaps(subnet("192.168.0.0/16"), &taken));
    assert!(!overlaps(subnet("192.168.101.0/24"), &taken));
    assert_eq!(
        free_subnet(&Networks::default(), &taken),
        Some(subnet("192.168.101.0/24"))
    );
    assert!(host_networks("").is_empty());
    assert!(host_networks("Iface\nx y z\n").is_empty());
}

#[test]
fn without_the_setup_new_vms_keep_their_own_nat() {
    let dir = tempfile::TempDir::new().unwrap();
    let host = Host::empty(dir.path().join("run"));
    assert!(matches!(ready(&host), Err(NotReady::SetUp(_))));
}

#[cfg(target_os = "linux")]
#[test]
fn the_setup_plans_a_name_nobody_uses_and_keeps_it() {
    let dir = tempfile::TempDir::new().unwrap();
    let host = Host::empty(dir.path().join("run"));
    assert_eq!(plan(&host).unwrap().name, "shared-nat");
    // Another user's bridge has the name.
    let theirs = net::interfaces::bridge("shared-nat");
    std::fs::create_dir_all(host.sysfs.join("class/net").join(theirs)).unwrap();
    let network = plan(&host).unwrap();
    assert_eq!(network.name, "shared-nat-2");
    // Once it is this user's, the setup makes the same one again.
    Networks::update(&host.networks, |n| n.add(network.clone())).unwrap();
    HostSettings {
        default_network: Some(network.name.clone()),
        ..HostSettings::default()
    }
    .save(&host.settings)
    .unwrap();
    let mine = net::interfaces::bridge("shared-nat-2");
    std::fs::create_dir_all(host.sysfs.join("class/net").join(mine)).unwrap();
    assert_eq!(plan(&host), Some(network));
    // No helper: not ready, and the setup is what fixes it.
    assert!(matches!(ready(&host), Err(NotReady::SetUp(_))));
}
