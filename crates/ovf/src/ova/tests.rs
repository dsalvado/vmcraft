#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

/// A tar of `files`, as `tar --format=ustar` (or, with `gnu`, GNU tar) writes it.
pub fn tar(files: &[(&str, &[u8])], gnu: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for (name, bytes) in files {
        let mut header = ustar::encode(name, bytes.len() as u64).unwrap();
        if gnu {
            header[257..265].copy_from_slice(b"ustar  \0");
            header[148..156].copy_from_slice(b"        ");
            let sum: u32 = header.iter().map(|&b| u32::from(b)).sum();
            header[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        }
        out.extend_from_slice(&header);
        out.extend_from_slice(bytes);
        out.resize(out.len() + ustar::padding(bytes.len() as u64) as usize, 0);
    }
    out.extend_from_slice(&[0u8; BLOCK * 2]);
    out
}

fn write(dir: &Path, bytes: &[u8]) -> PathBuf {
    let path = dir.join("vm.ova");
    std::fs::write(&path, bytes).unwrap();
    path
}

#[test]
fn an_ova_unpacks_with_each_file_hashed() {
    let dir = tempfile::tempdir().unwrap();
    for gnu in [false, true] {
        let ova = write(
            dir.path(),
            &tar(
                &[
                    ("./vm.ovf", "\u{feff}<Envelope/>".as_bytes()),
                    ("vm.mf", b"SHA256(vm.ovf)= x"),
                    ("vm-disk1.vmdk", &[7u8; 3000]),
                ],
                gnu,
            ),
        );
        let (name, text) = read_descriptor(&ova).unwrap();
        assert_eq!((name.as_str(), text.as_str()), ("vm.ovf", "<Envelope/>"));
        let out = dir.path().join(if gnu { "gnu" } else { "posix" });
        std::fs::create_dir(&out).unwrap();
        let mut seen = 0;
        let unpacked = unpack(&ova, &out, &mut |done| {
            seen = done;
            true
        })
        .unwrap();
        assert_eq!(unpacked.descriptor, "<Envelope/>");
        assert_eq!(unpacked.entries.len(), 3);
        let disk = unpacked.entry("vm-disk1.vmdk").unwrap();
        assert_eq!(disk.size, 3000);
        assert_eq!(disk.sums, Hashes::of(&[7u8; 3000]));
        assert_eq!(std::fs::read(&disk.path).unwrap(), vec![7u8; 3000]);
        assert!(seen >= 3000);
    }
}

#[test]
fn hostile_ovas_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (
            tar(&[("disk.vmdk", b"x"), ("vm.ovf", b"<a/>")], false),
            "first file",
        ),
        (
            tar(&[("vm.ovf", b"<a/>"), ("../evil", b"x")], false),
            "plain file name",
        ),
        (
            tar(&[("vm.ovf", b"<a/>"), ("sub/evil", b"x")], false),
            "plain file name",
        ),
        (
            tar(&[("vm.ovf", b"<a/>"), (".hidden", b"x")], false),
            "plain file name",
        ),
        (
            tar(
                &[("vm.ovf", b"<a/>"), ("a.vmdk", b"x"), ("A.VMDK", b"y")],
                false,
            ),
            "twice",
        ),
        (tar(&[("vm.ovf", &[0xff, 0xfe])], false), "UTF-8"),
        (Vec::new(), "empty"),
    ];
    for (n, (bytes, expected)) in cases.iter().enumerate() {
        let out = dir.path().join(format!("case{n}"));
        std::fs::create_dir(&out).unwrap();
        let err = unpack(&write(dir.path(), bytes), &out, &mut |_| true).unwrap_err();
        assert!(err.to_string().contains(expected), "case {n}: {err}");
        assert!(!dir.path().join("evil").exists());
    }
    // Cut short in the middle of a file.
    let mut short = tar(&[("vm.ovf", b"<a/>"), ("d.vmdk", &[1u8; 2000])], false);
    short.truncate(BLOCK * 3);
    let out = dir.path().join("short");
    std::fs::create_dir(&out).unwrap();
    let err = unpack(&write(dir.path(), &short), &out, &mut |_| true).unwrap_err();
    assert!(err.to_string().contains("ends too soon"), "{err}");
    // A link entry.
    let mut link = tar(&[("vm.ovf", b"<a/>"), ("l", b"")], false);
    link[BLOCK * 2 + 156] = b'2';
    let out = dir.path().join("link");
    std::fs::create_dir(&out).unwrap();
    assert!(unpack(&write(dir.path(), &link), &out, &mut |_| true).is_err());
    // Too big a descriptor is refused before it is read.
    let big = vec![b' '; MAX_DESCRIPTOR + 1];
    let err = read_descriptor(&write(dir.path(), &tar(&[("vm.ovf", &big)], false))).unwrap_err();
    assert!(matches!(err, OvfError::TooBig));
}

#[test]
fn unpacking_stops_when_cancelled() {
    let dir = tempfile::tempdir().unwrap();
    let big = vec![3u8; 3 * CHUNK];
    let ova = write(
        dir.path(),
        &tar(&[("vm.ovf", b"<a/>"), ("d.vmdk", &big)], false),
    );
    let out = dir.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let err = unpack(&ova, &out, &mut |done| done < 2 * CHUNK as u64).unwrap_err();
    assert!(matches!(err, OvfError::Cancelled));
}

// Property tests (M9.6).

/// Whatever was written in `dir`: only plain files directly in it, never a folder or link.
fn only_plain_files(dir: &Path) -> usize {
    let mut count = 0;
    for entry in std::fs::read_dir(dir).unwrap() {
        let kind = entry.unwrap().file_type().unwrap();
        assert!(kind.is_file(), "only files are written: {kind:?}");
        count += 1;
    }
    count
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(400))]

    #[test]
    fn any_names_stay_in_the_folder_or_are_refused(
        names in proptest::collection::vec(
            proptest::prop_oneof![
                "[a-zA-Z0-9._-]{1,20}",
                "(\\.\\./|/|\\./|[a-z]{1,4}/){1,3}[a-z.]{0,8}",
                "\\PC{1,12}",
            ],
            0..4),
        gnu in proptest::prelude::any::<bool>(),
    ) {
        let mut files: Vec<(&str, &[u8])> = vec![("vm.ovf", b"<Envelope/>")];
        files.extend(names.iter().filter(|n| ustar::encode(n, 1).is_ok()).map(|n| (n.as_str(), b"x".as_slice())));
        let dir = tempfile::tempdir().unwrap();
        let ova = write(dir.path(), &tar(&files, gnu));
        let _ = read_descriptor(&ova);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let result = unpack(&ova, &out, &mut |_| true);
        let written = only_plain_files(&out);
        if let Ok(unpacked) = result {
            proptest::prop_assert_eq!(written, unpacked.entries.len());
            for entry in &unpacked.entries {
                proptest::prop_assert!(crate::plain_name(&entry.name), "{}", entry.name);
            }
        }
        // Nothing beside the folder.
        proptest::prop_assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn damaged_ovas_are_read_or_refused(
        changes in proptest::collection::vec(
            (proptest::prelude::any::<proptest::sample::Index>(), proptest::prelude::any::<u8>()), 1..6),
        cut in proptest::prelude::any::<Option<proptest::sample::Index>>(),
    ) {
        let mut bytes = tar(
            &[("vm.ovf", b"<Envelope/>"), ("vm.mf", b"SHA256(vm.ovf)= x"), ("disk.vmdk", &[7u8; 1500])],
            false,
        );
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        if let Some(cut) = cut {
            bytes.truncate(cut.index(bytes.len()));
        }
        let dir = tempfile::tempdir().unwrap();
        let ova = write(dir.path(), &bytes);
        let _ = read_descriptor(&ova);
        let out = dir.path().join("out");
        std::fs::create_dir(&out).unwrap();
        let _ = unpack(&ova, &out, &mut |_| true);
        only_plain_files(&out);
    }
}
