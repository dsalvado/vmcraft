#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::fs;

use super::*;

/// A fake sysfs with `/bus/usb/devices` as the kernel lays it out (folders here, where
/// the kernel has symlinks).
struct Sysfs(tempfile::TempDir);

impl Sysfs {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("bus/usb/devices")).unwrap();
        Self(dir)
    }

    fn root(&self) -> &Path {
        self.0.path()
    }

    /// A device at `port` with `files`, and an interface of each class in `interfaces`.
    fn device(&self, port: &str, files: &[(&str, &[u8])], interfaces: &[&str]) {
        let dir = self.0.path().join("bus/usb/devices").join(port);
        fs::create_dir_all(&dir).unwrap();
        for (name, value) in files {
            fs::write(dir.join(name), value).unwrap();
        }
        for (n, class) in interfaces.iter().enumerate() {
            let interface = dir.join(format!("{port}:1.{n}"));
            fs::create_dir_all(&interface).unwrap();
            fs::write(interface.join("bInterfaceClass"), format!("{class}\n")).unwrap();
        }
    }

    /// A typical device: these ids, names and class.
    fn typical(&self, port: &str, ids: (&str, &str), names: (&str, &str), class: &str) {
        let bus = port.split('-').next().unwrap();
        self.device(
            port,
            &[
                ("busnum", format!("{bus}\n").as_bytes()),
                ("devnum", b"7\n"),
                ("idVendor", format!("{}\n", ids.0).as_bytes()),
                ("idProduct", format!("{}\n", ids.1).as_bytes()),
                ("bDeviceClass", format!("{class}\n").as_bytes()),
                ("speed", b"480\n"),
                ("manufacturer", format!("{}\n", names.0).as_bytes()),
                ("product", format!("{}\n", names.1).as_bytes()),
            ],
            &[],
        );
    }
}

#[test]
fn devices_are_read_with_their_kinds_and_hubs_left_out() {
    let sysfs = Sysfs::new();
    // A root hub and a hub: left out.
    sysfs.typical(
        "usb1",
        ("1d6b", "0002"),
        ("Linux", "xHCI Host Controller"),
        "09",
    );
    sysfs.typical(
        "1-4",
        ("2109", "2817"),
        ("VIA Labs, Inc.   ", "USB2.0 Hub   "),
        "09",
    );
    // A headset: audio and input, from its interfaces.
    sysfs.device(
        "1-4.4",
        &[
            ("busnum", b"1\n"),
            ("devnum", b"13\n"),
            ("idVendor", b"046D\n"),
            ("idProduct", b"0a64\n"),
            ("bDeviceClass", b"ef\n"),
            ("speed", b"12\n"),
            ("manufacturer", b"Logitech\n"),
            ("product", b"Logi USB Headset\n"),
            ("serial", b"000000000000\n"),
        ],
        &["01", "01", "01", "03"],
    );
    // Bluetooth with no strings at all.
    sysfs.device(
        "1-14",
        &[
            ("busnum", b"1\n"),
            ("devnum", b"9\n"),
            ("idVendor", b"8087\n"),
            ("idProduct", b"0a2b\n"),
            ("bDeviceClass", b"e0\n"),
            ("speed", b"1.5\n"),
        ],
        &["e0", "e0"],
    );
    let devices = list(sysfs.root());
    let ports: Vec<&str> = devices.iter().map(|d| d.port.as_str()).collect();
    assert_eq!(ports, ["1-4.4", "1-14"], "by port number, hubs left out");

    let headset = &devices[0];
    assert_eq!((headset.bus, headset.address), (1, 13));
    assert_eq!(
        (headset.vendor.as_str(), headset.product.as_str()),
        ("046d", "0a64")
    );
    assert_eq!(headset.kinds, [Kind::Audio, Kind::Input]);
    assert_eq!(headset.display_name(), "Logitech Logi USB Headset");
    assert_eq!(headset.serial.as_deref(), Some("000000000000"));
    assert_eq!(headset.node(), Path::new("/dev/bus/usb/001/013"));
    assert_eq!(headset.speed_name(), "full");

    let bluetooth = &devices[1];
    assert_eq!(bluetooth.kinds, [Kind::Wireless]);
    assert_eq!(bluetooth.display_name(), "USB wireless adapter 8087:0a2b");
    assert_eq!(bluetooth.speed_name(), "low");
}

#[test]
fn a_makers_name_is_not_said_twice() {
    let sysfs = Sysfs::new();
    sysfs.typical(
        "2-1",
        ("17ef", "305a"),
        ("LENOVO", "Lenovo ThinkPad Dock"),
        "00",
    );
    sysfs.typical("2-2", ("0781", "5583"), ("SanDisk", ""), "00");
    let devices = list(sysfs.root());
    assert_eq!(devices[0].display_name(), "Lenovo ThinkPad Dock");
    assert_eq!(devices[1].display_name(), "SanDisk device");
}

#[test]
fn hostile_files_are_cleaned_or_refused() {
    let sysfs = Sysfs::new();
    let long = "x".repeat(5000);
    // Control characters and a huge name: cleaned and cut.
    sysfs.device(
        "3-1",
        &[
            ("busnum", b"3\n"),
            ("devnum", b"2\n"),
            ("idVendor", b"abcd\n"),
            ("idProduct", b"0001\n"),
            ("bDeviceClass", b"00\n"),
            ("speed", b"5000\n"),
            ("manufacturer", b"Evil\x1b[31m\x07 Corp\n"),
            ("product", long.as_bytes()),
            ("serial", b"has space\n"),
        ],
        &["08"],
    );
    // Bad ids or numbers: left out whole.
    for (port, file, value) in [
        ("3-2", "idVendor", &b"12345\n"[..]),
        ("3-3", "idProduct", b"zzzz\n"),
        ("3-4", "busnum", b"-1\n"),
        ("3-5", "speed", b"NaN\n"),
    ] {
        sysfs.typical(port, ("1234", "5678"), ("A", "B"), "00");
        fs::write(
            sysfs.root().join("bus/usb/devices").join(port).join(file),
            value,
        )
        .unwrap();
    }
    // Names that aren't device folders.
    sysfs.typical("3-1:1.0", ("1234", "5678"), ("A", "B"), "00");
    sysfs.typical("../3-9", ("1234", "5678"), ("A", "B"), "00");

    let devices = list(sysfs.root());
    assert_eq!(devices.len(), 1, "{devices:?}");
    let device = &devices[0];
    assert_eq!(device.manufacturer.as_deref(), Some("Evil[31m Corp"));
    assert_eq!(
        device.product_name.as_ref().unwrap().chars().count(),
        MAX_TEXT
    );
    assert_eq!(device.serial, None, "a serial with a space isn't kept");
    assert_eq!(device.kinds, [Kind::Storage]);
    assert_eq!(device.speed_name(), "super");
}

#[test]
fn device_folder_names_are_checked() {
    for good in ["1-4", "1-4.4.3.1", "12-1"] {
        assert!(is_device_name(good), "{good}");
    }
    for bad in [
        "usb1", "1-4:1.0", "1-", "-4", "1-4..3", "a-1", "1-4/../x", "",
    ] {
        assert!(!is_device_name(bad), "{bad}");
    }
}

#[test]
fn no_usb_folder_is_no_devices() {
    let dir = tempfile::tempdir().unwrap();
    assert!(list(dir.path()).is_empty());
}

#[test]
fn this_hosts_devices_can_be_read() {
    // Whatever this host has (maybe nothing, in a container): never a panic.
    for device in list(Path::new("/sys")) {
        assert!(is_device_name(&device.port));
        assert_eq!(device.vendor.len(), 4);
        let _ = serde_json::to_value(&device).unwrap();
    }
}

#[test]
fn one_device_and_its_numbers_are_read_by_port() {
    let sysfs = Sysfs::new();
    sysfs.typical("1-2", ("1234", "5678"), ("Acme", "Stick"), "00");
    sysfs.typical("1-3", ("05e3", "0610"), ("Hub", "Hub"), "09");
    let devices = sysfs.root().join("bus/usb/devices");
    fs::write(devices.join("1-2/dev"), "189:6\n").unwrap();
    fs::write(devices.join("1-3/dev"), "189:7\n").unwrap();

    let device = at(sysfs.root(), "1-2").unwrap();
    assert_eq!((device.vendor.as_str(), device.address), ("1234", 7));
    assert_eq!(device_numbers(sysfs.root(), "1-2"), Some((189, 6)));
    assert_eq!(at(sysfs.root(), "1-3"), None, "a hub");
    assert_eq!(at(sysfs.root(), "1-9"), None, "nothing there");
    assert_eq!(at(sysfs.root(), "../1-2"), None);
    assert_eq!(device_numbers(sysfs.root(), "1-2/../1-3"), None);
    for bad in ["189", "189:", ":6", "a:6", "189:6:1", "99999999999:1"] {
        fs::write(devices.join("1-2/dev"), bad).unwrap();
        assert_eq!(device_numbers(sysfs.root(), "1-2"), None, "{bad}");
    }
}

#[test]
fn a_device_is_settled_once_each_interface_has_a_driver() {
    let sysfs = Sysfs::new();
    sysfs.device("1-2", &[], &[]);
    assert!(!settled(sysfs.root(), "1-2"), "no interfaces yet");
    sysfs.device("1-2", &[], &["08", "03"]);
    assert!(!settled(sysfs.root(), "1-2"), "no drivers yet");
    let devices = sysfs.root().join("bus/usb/devices");
    fs::create_dir(devices.join("1-2/1-2:1.0/driver")).unwrap();
    assert!(!settled(sysfs.root(), "1-2"), "one driver of two");
    fs::create_dir(devices.join("1-2/1-2:1.1/driver")).unwrap();
    assert!(settled(sysfs.root(), "1-2"));
    assert!(settled(sysfs.root(), "1-9"), "gone: nothing to wait for");
    assert!(
        settled(sysfs.root(), "../1-2"),
        "a bad name: nothing to wait for"
    );
}

fn uevent(fields: &[&str]) -> Vec<u8> {
    let mut message = Vec::new();
    for field in fields {
        message.extend_from_slice(field.as_bytes());
        message.push(0);
    }
    message
}

#[test]
fn usb_device_uevents_are_read() {
    use uevent::{Action, Event, parse};
    let devpath = "/devices/pci0000:00/0000:00:14.0/usb2/2-1/2-1.4";
    let add = uevent(&[
        &format!("add@{devpath}"),
        "ACTION=add",
        &format!("DEVPATH={devpath}"),
        "SUBSYSTEM=usb",
        "MAJOR=189",
        "MINOR=132",
        "DEVNAME=bus/usb/002/005",
        "DEVTYPE=usb_device",
        "PRODUCT=781/5583/100",
        "BUSNUM=002",
        "DEVNUM=005",
        "SEQNUM=4242",
    ]);
    assert_eq!(
        parse(&add),
        Some(Event {
            action: Action::Add,
            port: "2-1.4".into(),
            bus: 2,
            address: 5
        })
    );
    let text = String::from_utf8(add.clone()).unwrap();
    let remove = text.replace("add", "remove").into_bytes();
    assert_eq!(parse(&remove).unwrap().action, Action::Remove);

    // Interfaces, other subsystems and actions, bad ports and numbers, mismatched
    // paths and udev's own messages: nothing.
    for (from, to) in [
        ("DEVTYPE=usb_device", "DEVTYPE=usb_interface"),
        ("SUBSYSTEM=usb", "SUBSYSTEM=block"),
        ("ACTION=add", "ACTION=bind"),
        ("BUSNUM=002", "BUSNUM=-2"),
        ("DEVNUM=005", "DEVNUM=99999999"),
        ("DEVPATH=/devices", "DEVPATH=/other"),
        ("2-1/2-1.4\0", "2-1/usb9\0"),
        ("add@", "libudev\0add@"),
    ] {
        let changed = text.replace(from, to).into_bytes();
        assert_eq!(parse(&changed), None, "{from} -> {to}");
    }
    assert_eq!(parse(b""), None);
    assert_eq!(parse(&[0xff; 64]), None);
}

#[cfg(target_os = "linux")]
#[test]
fn the_kernels_uevents_can_be_listened_to() {
    // Any user may listen; nothing need come in the time given.
    let listener = uevent::Listener::open().unwrap();
    let _ = listener.next(std::time::Duration::from_millis(50)).unwrap();
}

// Property tests (M9.6): a device's strings come from the device, uevents from the
// kernel's socket; neither is trusted.

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(400))]

    #[test]
    fn any_device_files_are_cleaned_or_refused(
        values in proptest::collection::vec(proptest::collection::vec(proptest::prelude::any::<u8>(), 0..40), 9),
        port in proptest::prop_oneof!["[0-9]{1,3}-[0-9]{1,3}(\\.[0-9]{1,2}){0,3}", "\\PC{1,10}"],
    ) {
        proptest::prop_assume!(!port.contains('/') && port != "." && port != "..");
        let sysfs = Sysfs::new();
        let names = ["busnum", "devnum", "idVendor", "idProduct", "bDeviceClass", "speed",
            "manufacturer", "product", "serial"];
        let files: Vec<(&str, &[u8])> =
            names.iter().zip(values.iter()).map(|(n, v)| (*n, v.as_slice())).collect();
        sysfs.device(&port, &files, &["03"]);
        for device in list(sysfs.root()) {
            let shown = device.display_name();
            proptest::prop_assert!(!shown.chars().any(char::is_control), "{:?}", shown);
            proptest::prop_assert!(device.node().starts_with("/dev/bus/usb"));
            let _ = device.speed_name();
        }
        let _ = at(sysfs.root(), &port);
        let _ = device_numbers(sysfs.root(), &port);
    }

    #[test]
    fn any_uevent_is_read_or_ignored(
        bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..400),
        fields in proptest::collection::vec(
            proptest::prop_oneof![
                "(ACTION|DEVPATH|SUBSYSTEM|DEVTYPE|BUSNUM|DEVNUM)=[ -~]{0,30}",
                proptest::strategy::Just("SUBSYSTEM=usb".to_owned()),
                proptest::strategy::Just("DEVTYPE=usb_device".to_owned()),
                proptest::strategy::Just("ACTION=add".to_owned()),
                "\\PC{0,20}",
            ],
            0..10),
        path in "(/[a-z0-9:.-]{1,10}){0,4}",
    ) {
        let _ = uevent::parse(&bytes);
        let mut all = vec![format!("add@{path}"), format!("DEVPATH={path}")];
        all.extend(fields);
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        if let Some(event) = uevent::parse(&uevent(&refs)) {
            proptest::prop_assert!(is_device_name(&event.port), "{}", event.port);
        }
    }
}
