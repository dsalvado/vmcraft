#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Cursor;

use super::*;

const PRIMARY_ROOT: usize = 20;
const JOLIET_ROOT: usize = 21;
const TOTAL: usize = 24;

fn put(image: &mut [u8], at: usize, bytes: &[u8]) {
    image[at..at + bytes.len()].copy_from_slice(bytes);
}

fn both32(value: u32) -> Vec<u8> {
    [value.to_le_bytes(), value.to_be_bytes()].concat()
}

fn record(extent: u32, size: u32, folder: bool, name: &[u8]) -> Vec<u8> {
    let mut out = vec![0_u8; 33];
    out[2..10].copy_from_slice(&both32(extent));
    out[10..18].copy_from_slice(&both32(size));
    out[25] = if folder { 2 } else { 0 };
    out[32] = name.len() as u8;
    out.extend_from_slice(name);
    if out.len() % 2 == 1 {
        out.push(0);
    }
    out[0] = out.len() as u8;
    out
}

fn descriptor(kind: u8, label: &str, root: usize, joliet: bool) -> Vec<u8> {
    let mut sector = vec![0_u8; SECTOR];
    sector[0] = kind;
    put(&mut sector, 1, b"CD001");
    sector[6] = 1;
    let mut padded = label.as_bytes().to_vec();
    padded.resize(32, b' ');
    put(&mut sector, 40, &padded);
    put(&mut sector, 80, &both32(TOTAL as u32));
    put(&mut sector, 128, &[0, 8, 8, 0]);
    if joliet {
        put(&mut sector, 88, b"%/E");
    }
    put(
        &mut sector,
        156,
        &record(root as u32, SECTOR as u32, true, &[0]),
    );
    sector
}

/// An image labelled `label` whose top folder holds `primary` names, and `joliet` names
/// in a Joliet tree when given; each name is a folder when it ends with `/`.
fn image(label: &str, primary: &[&[u8]], joliet: Option<&[&str]>) -> Vec<u8> {
    let mut out = vec![0_u8; TOTAL * SECTOR];
    put(
        &mut out,
        16 * SECTOR,
        &descriptor(1, label, PRIMARY_ROOT, false),
    );
    let mut next = 17;
    if joliet.is_some() {
        put(
            &mut out,
            17 * SECTOR,
            &descriptor(2, label, JOLIET_ROOT, true),
        );
        next = 18;
    }
    let mut end = vec![0_u8; SECTOR];
    end[0] = 255;
    put(&mut end, 1, b"CD001");
    put(&mut out, next * SECTOR, &end);

    let folder = |names: Vec<(Vec<u8>, bool)>, own: usize| {
        let mut records = record(own as u32, SECTOR as u32, true, &[0]);
        records.extend(record(own as u32, SECTOR as u32, true, &[1]));
        for (at, (name, folder)) in names.into_iter().enumerate() {
            records.extend(record(22, 1000 + at as u32, folder, &name));
        }
        records
    };
    let primary = primary
        .iter()
        .map(|name| match name.strip_suffix(b"/") {
            Some(name) => (name.to_vec(), true),
            None => (name.to_vec(), false),
        })
        .collect();
    put(
        &mut out,
        PRIMARY_ROOT * SECTOR,
        &folder(primary, PRIMARY_ROOT),
    );
    if let Some(names) = joliet {
        let names = names
            .iter()
            .map(|name| {
                let (name, folder) = match name.strip_suffix('/') {
                    Some(name) => (name, true),
                    None => (*name, false),
                };
                let bytes = name.encode_utf16().flat_map(u16::to_be_bytes).collect();
                (bytes, folder)
            })
            .collect();
        put(&mut out, JOLIET_ROOT * SECTOR, &folder(names, JOLIET_ROOT));
    }
    out
}

fn read_bytes(bytes: &[u8]) -> Result<Volume, IsoError> {
    read(&mut Cursor::new(bytes))
}

fn names(volume: &Volume) -> Vec<&str> {
    volume
        .root
        .iter()
        .map(|entry| entry.name.as_str())
        .collect()
}

#[test]
fn the_label_and_top_folder_are_read_without_versions() {
    let bytes = image(
        "virtio-win-0.1.285",
        &[b"AMD64/", b"README.TXT;1", b"NOEXT.;1", b"SETUP.EXE"],
        None,
    );
    let volume = read_bytes(&bytes).unwrap();
    assert_eq!(volume.label, "virtio-win-0.1.285");
    assert!(!volume.joliet);
    assert_eq!(
        names(&volume),
        ["AMD64", "README.TXT", "NOEXT", "SETUP.EXE"]
    );
    assert!(volume.root[0].folder);
    assert_eq!(volume.root[1].size, 1001);
    let setup = volume.entry("setup.exe").unwrap();
    assert!(!setup.folder);
    assert!(volume.entry("missing").is_none());
}

#[test]
fn joliet_names_are_preferred() {
    let bytes = image(
        "TOOLS",
        &[b"VIRTIO_W.EXE;1"],
        Some(&["virtio-win-guest-tools.exe", "amd64/", "Ünïcode.txt"]),
    );
    let volume = read_bytes(&bytes).unwrap();
    assert!(volume.joliet);
    assert_eq!(
        names(&volume),
        ["virtio-win-guest-tools.exe", "amd64", "Ünïcode.txt"]
    );
    assert!(volume.entry("VIRTIO-WIN-GUEST-TOOLS.EXE").is_some());
}

#[test]
fn the_seed_writers_images_read_back() {
    let bytes = seed::iso::image("cidata", &[("META-DATA", b"x"), ("USER-DATA", b"yy")]).unwrap();
    let volume = read_bytes(&bytes).unwrap();
    assert_eq!(volume.label, "cidata");
    assert_eq!(names(&volume), ["META-DATA", "USER-DATA"]);
    assert_eq!(volume.entry("user-data").unwrap().size, 2);
}

#[test]
fn names_with_separators_or_control_characters_are_left_out() {
    let bytes = image(
        "X",
        &[b"GOOD", b"A/B", b"C\\D", b"E\x07F", b"..", b"\xff\xfe"],
        Some(&["good", "a/b", "c\u{1}d", ".."]),
    );
    assert_eq!(names(&read_bytes(&bytes).unwrap()), ["good"]);
    let primary = image("X", &[b"GOOD", b"A/B", b"\xff\xfe", b"..", b"E\x07F"], None);
    assert_eq!(names(&read_bytes(&primary).unwrap()), ["GOOD"]);
}

#[test]
fn what_isnt_an_image_is_said() {
    assert_eq!(
        read_bytes(&[]),
        Err(IsoError::Damaged("the image ends early"))
    );
    assert_eq!(read_bytes(&vec![0; 40 * SECTOR]), Err(IsoError::NotIso));
}

#[test]
fn damaged_images_are_refused() {
    let good = image("X", &[b"A"], None);

    // The top folder outside the volume.
    let mut bytes = good.clone();
    let root = 16 * SECTOR + 156;
    put(&mut bytes, root + 2, &both32(TOTAL as u32 + 5));
    assert!(matches!(read_bytes(&bytes), Err(IsoError::Damaged(_))));

    // A top folder claiming 4 GiB is read only up to the limit, so it's outside here.
    let mut bytes = good.clone();
    put(&mut bytes, root + 10, &both32(u32::MAX));
    assert!(matches!(read_bytes(&bytes), Err(IsoError::Damaged(_))));

    // A record crossing a sector's end.
    let mut bytes = good.clone();
    put(&mut bytes, root + 10, &both32(2 * SECTOR as u32));
    // Nameless records of 254 bytes after the three real ones (102 bytes): the eighth
    // starts at 1880 and runs past 2048.
    for at in (102..SECTOR).step_by(254) {
        bytes[PRIMARY_ROOT * SECTOR + at] = 254;
    }
    assert_eq!(
        read_bytes(&bytes),
        Err(IsoError::Damaged("a folder record"))
    );

    // A record longer than its folder (said to be 100 bytes), or too short to be one.
    for length in [255_u8, 20] {
        let mut bytes = good.clone();
        put(&mut bytes, root + 10, &both32(100));
        bytes[PRIMARY_ROOT * SECTOR + 68] = length;
        assert_eq!(
            read_bytes(&bytes),
            Err(IsoError::Damaged("a folder record")),
            "{length}"
        );
    }

    // A name longer than its record.
    let mut bytes = good.clone();
    bytes[PRIMARY_ROOT * SECTOR + 68 + 32] = 200;
    assert!(read_bytes(&bytes).is_err());

    // Another block size.
    let mut bytes = good.clone();
    put(&mut bytes, 16 * SECTOR + 128, &[0, 2, 2, 0]);
    assert!(read_bytes(&bytes).is_err());

    // Descriptors that never end.
    let mut bytes = vec![0_u8; 60 * SECTOR];
    for sector in 16..60 {
        put(&mut bytes, sector * SECTOR, &descriptor(3, "X", 20, false));
    }
    put(&mut bytes, 16 * SECTOR, &descriptor(1, "X", 20, false));
    assert_eq!(
        read_bytes(&bytes),
        Err(IsoError::Damaged("the volume descriptors never end"))
    );

    // A top folder that isn't a folder.
    let mut bytes = good;
    bytes[root + 25] = 0;
    assert!(read_bytes(&bytes).is_err());
}

/// A good image with up to eight bytes changed: mostly in the descriptors and folders,
/// sometimes anywhere.
fn damaged() -> impl proptest::strategy::Strategy<Value = Vec<u8>> {
    use proptest::prelude::*;
    let good = image("virtio-win-0.1.1", &[b"A", b"B/"], Some(&["a", "b/"]));
    let len = good.len();
    proptest::collection::vec(
        (
            prop_oneof![3 => 16 * SECTOR..22 * SECTOR, 1 => 0..len],
            any::<u8>(),
        ),
        1..8,
    )
    .prop_map(move |changes| {
        let mut bytes = good.clone();
        for (at, value) in changes {
            if let Some(byte) = bytes.get_mut(at) {
                *byte = value;
            }
        }
        bytes
    })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

    #[test]
    fn random_damage_never_panics(bytes in damaged(), cut in 0..TOTAL * SECTOR + 1) {
        let _ = read_bytes(&bytes);
        let _ = read_bytes(&bytes[..cut.min(bytes.len())]);
    }

}

proptest::proptest! {
    // Big inputs, so fewer cases; a volume descriptor's magic is put in half of them so
    // the reader goes past its first check.
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(200))]

    #[test]
    fn random_bytes_never_panic(
        mut bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..24 * SECTOR),
        magic in proptest::prelude::any::<bool>(),
    ) {
        if magic {
            for (n, at) in (16..22).map(|s| s * SECTOR).enumerate() {
                if let Some(slot) = bytes.get_mut(at..at + 6) {
                    slot.copy_from_slice(&[[1_u8, 2, 255][n % 3], b'C', b'D', b'0', b'0', b'1']);
                }
            }
        }
        let _ = read_bytes(&bytes);
    }
}
