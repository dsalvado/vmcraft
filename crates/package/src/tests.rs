#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use super::*;

fn item(name: &str) -> Item {
    Item {
        id: Uuid::from_u128(name.len() as u128 + 1),
        name: name.into(),
        arch: Arch::X86_64,
    }
}

fn network() -> Network {
    serde_json::from_value(serde_json::json!({
        "name": "Lab", "mode": "host-only", "subnet": "10.20.30.0/24", "dhcp": true
    }))
    .unwrap()
}

fn path(text: &str) -> BundlePath {
    BundlePath::new(text).unwrap()
}

fn yes() -> impl FnMut(u64) -> bool {
    |_| true
}

/// A folder with bundle files to pack.
struct Fixture {
    dir: tempfile::TempDir,
    sources: Vec<Source>,
    contents: Vec<Vec<u8>>,
}

impl Fixture {
    fn new(files: &[(Part, &str, Vec<u8>)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let mut sources = Vec::new();
        let mut contents = Vec::new();
        for (index, (part, name, bytes)) in files.iter().enumerate() {
            let file = dir.path().join(format!("source{index}"));
            fs::write(&file, bytes).unwrap();
            sources.push(Source {
                part: *part,
                path: path(name),
                file,
            });
            contents.push(bytes.clone());
        }
        Self {
            dir,
            sources,
            contents,
        }
    }

    fn package(&self) -> PathBuf {
        self.dir.path().join("Debian.vmcraftpkg")
    }

    fn staging(&self) -> PathBuf {
        self.dir.path().join("staging")
    }
}

fn varied() -> Vec<(Part, &'static str, Vec<u8>)> {
    let mut sparse = vec![0u8; 3 * CHUNK + 17];
    sparse[CHUNK + 5] = 9;
    vec![
        (Part::Vm, "vm.json", br#"{"name":"Debian"}"#.to_vec()),
        (Part::Vm, "disks/disk0.qcow2", sparse),
        (
            Part::Vm,
            "snapshots/1/disk0.qcow2",
            (0..=255u8).cycle().take(1000).collect(),
        ),
        (Part::Vm, "empty", Vec::new()),
        (Part::Template, "vm.json", br#"{"name":"Base"}"#.to_vec()),
        (Part::Template, "disks/disk0.qcow2", vec![7u8; 512]),
    ]
}

#[test]
fn a_package_unpacks_to_the_same_files() {
    let fixture = Fixture::new(&varied());
    let mut header = Header::new(item("Debian"), Some(item("Base")), vec![network()]);
    header.spec = Some(serde_json::json!({"name": "Debian", "future": true}));
    header.origin = Some(Origin {
        qemu: Some((11, 2)),
        cpu: Some("Some CPU".into()),
        memory_saved_by: Some((10, 1)),
    });
    let mut written_progress = 0;
    let manifest = write(
        &fixture.package(),
        header.clone(),
        &fixture.sources,
        &mut |done| {
            assert!(done >= written_progress);
            written_progress = done;
            true
        },
    )
    .unwrap();
    let total: u64 = fixture.contents.iter().map(|c| c.len() as u64).sum();
    assert_eq!(written_progress, total);
    assert_eq!(manifest.files.len(), fixture.sources.len() + 1);
    assert_eq!(manifest.files[0].path, HEADER_NAME);
    assert!(
        !fixture
            .dir
            .path()
            .join(".Debian.vmcraftpkg.partial")
            .exists()
    );

    let peeked = peek(&fixture.package()).unwrap();
    assert_eq!(peeked.vm, header.vm);
    assert_eq!(peeked.template, header.template);
    assert_eq!(peeked.networks, header.networks);
    assert_eq!(peeked.spec, header.spec);
    assert_eq!(peeked.origin, header.origin);
    assert_eq!(peeked.files, 6);
    assert_eq!(peeked.bytes, total);

    let package = extract(&fixture.package(), &fixture.staging(), &mut yes()).unwrap();
    assert_eq!(package.header, peeked);
    assert_eq!(package.manifest, manifest);
    for ((source, bytes), (part, path)) in fixture
        .sources
        .iter()
        .zip(&fixture.contents)
        .zip(&package.files)
    {
        assert_eq!((source.part, &source.path), (*part, path));
        let unpacked = fixture.staging().join(part.folder()).join(path.as_str());
        assert_eq!(&fs::read(unpacked).unwrap(), bytes, "{path}");
    }
}

#[test]
fn writing_refuses_what_it_cant_pack_and_leaves_nothing() {
    let fixture = Fixture::new(&varied());
    let lone = Header::new(item("Debian"), None, Vec::new());
    let error = write(&fixture.package(), lone, &fixture.sources, &mut yes()).unwrap_err();
    assert!(matches!(error, PackageError::Invalid(_)), "{error}");

    let header = Header::new(item("Debian"), Some(item("Base")), Vec::new());
    let mut twice = fixture.sources.clone();
    twice.push(twice[0].clone());
    let error = write(&fixture.package(), header.clone(), &twice, &mut yes()).unwrap_err();
    assert!(matches!(error, PackageError::Invalid(_)), "{error}");

    #[cfg(unix)]
    {
        let link = fixture.dir.path().join("link");
        std::os::unix::fs::symlink(&fixture.sources[0].file, &link).unwrap();
        let mut linked = fixture.sources.clone();
        linked[0].file = link;
        let error = write(&fixture.package(), header.clone(), &linked, &mut yes()).unwrap_err();
        assert!(matches!(error, PackageError::Invalid(_)), "{error}");
    }

    let error = write(
        &fixture.package(),
        header.clone(),
        &fixture.sources,
        &mut |done| done < 1000,
    )
    .unwrap_err();
    assert!(matches!(error, PackageError::Cancelled), "{error}");

    assert!(!fixture.package().exists());
    assert!(
        !fixture
            .dir
            .path()
            .join(".Debian.vmcraftpkg.partial")
            .exists()
    );

    fs::write(fixture.package(), b"someone else's").unwrap();
    let error = write(&fixture.package(), header, &fixture.sources, &mut yes()).unwrap_err();
    assert!(matches!(error, PackageError::Exists(_)), "{error}");
    assert_eq!(fs::read(fixture.package()).unwrap(), b"someone else's");
}

#[test]
fn a_file_that_changes_while_packed_fails_the_package() {
    let fixture = Fixture::new(&[(Part::Vm, "disk.raw", vec![1u8; 3 * CHUNK])]);
    let header = Header::new(item("Debian"), None, Vec::new());
    let file = fixture.sources[0].file.clone();
    let error = write(&fixture.package(), header, &fixture.sources, &mut |done| {
        if done == CHUNK as u64 {
            File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_len(10)
                .unwrap();
        }
        true
    })
    .unwrap_err();
    assert!(matches!(error, PackageError::Changed(_)), "{error}");
    assert!(!fixture.package().exists());
}

#[test]
fn unpacking_needs_a_new_folder_and_cleans_up_when_cancelled() {
    let fixture = Fixture::new(&varied());
    let header = Header::new(item("Debian"), Some(item("Base")), Vec::new());
    write(&fixture.package(), header, &fixture.sources, &mut yes()).unwrap();

    fs::create_dir(fixture.staging()).unwrap();
    let error = extract(&fixture.package(), &fixture.staging(), &mut yes()).unwrap_err();
    assert!(matches!(error, PackageError::Exists(_)), "{error}");
    assert!(
        fixture.staging().exists(),
        "a folder it didn't make is kept"
    );
    fs::remove_dir(fixture.staging()).unwrap();

    let error = extract(&fixture.package(), &fixture.staging(), &mut |done| {
        done < 2 * CHUNK as u64
    })
    .unwrap_err();
    assert!(matches!(error, PackageError::Cancelled), "{error}");
    assert!(!fixture.staging().exists());
}

// Hostile packages, built entry by entry.

struct Raw {
    entries: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Raw {
    /// A valid package of `files`, as header blocks and data, ready to be spoiled.
    fn valid(template: bool, files: &[(&str, &[u8])]) -> Self {
        let mut header = Header::new(item("Debian"), template.then(|| item("Base")), Vec::new());
        header.files = files.len() as u32;
        header.bytes = files.iter().map(|(_, data)| data.len() as u64).sum();
        let mut raw = Self {
            entries: Vec::new(),
        };
        raw.push(HEADER_NAME, &serde_json::to_vec(&header).unwrap());
        for (name, data) in files {
            raw.push(name, data);
        }
        let manifest = raw.manifest();
        raw.push(MANIFEST_NAME, &serde_json::to_vec(&manifest).unwrap());
        raw
    }

    fn push(&mut self, name: &str, data: &[u8]) {
        let block = ustar::encode(name, data.len() as u64).unwrap();
        self.entries.push((block.to_vec(), data.to_vec()));
    }

    fn manifest(&self) -> Manifest {
        Manifest {
            format: FORMAT,
            files: self
                .entries
                .iter()
                .map(|(block, data)| Listed {
                    path: ustar::decode(block.as_slice().try_into().unwrap())
                        .unwrap()
                        .unwrap()
                        .name,
                    size: data.len() as u64,
                    sha256: hex(&Sha256::digest(data)),
                })
                .collect(),
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (block, data) in &self.entries {
            out.extend(block);
            out.extend(data);
            out.resize(out.len() + ustar::padding(data.len() as u64) as usize, 0);
        }
        out.extend([0u8; 2 * BLOCK]);
        out
    }

    /// Replaces the manifest with `manifest`.
    fn set_manifest(&mut self, manifest: &Manifest) {
        self.entries.pop();
        self.push(MANIFEST_NAME, &serde_json::to_vec(manifest).unwrap());
    }
}

fn reseal(block: &mut [u8]) {
    block[148..156].copy_from_slice(b"        ");
    let sum: u32 = block.iter().map(|&b| u32::from(b)).sum();
    block[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
}

/// Unpacks `bytes`, expecting it to be refused with nothing left behind.
fn refused(bytes: &[u8]) -> PackageError {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("hostile.vmcraftpkg");
    fs::write(&package, bytes).unwrap();
    let staging = dir.path().join("inside").join("staging");
    fs::create_dir(dir.path().join("inside")).unwrap();
    let error = extract(&package, &staging, &mut yes()).unwrap_err();
    assert!(!staging.exists(), "the staging folder is removed: {error}");
    let mut left: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    left.sort();
    assert_eq!(left, ["hostile.vmcraftpkg", "inside"], "{error}");
    assert_eq!(fs::read_dir(dir.path().join("inside")).unwrap().count(), 0);
    error
}

fn assert_damaged(error: PackageError, words: &str) {
    match error {
        PackageError::Damaged(reason) => assert!(reason.contains(words), "{reason}"),
        other => panic!("expected damage ({words}), got {other}"),
    }
}

const DISK: (&str, &[u8]) = ("vm/disks/disk0.qcow2", b"a disk");

#[test]
fn the_raw_builder_makes_packages_that_unpack() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("p");
    fs::write(
        &package,
        Raw::valid(true, &[DISK, ("template/disk", b"t")]).bytes(),
    )
    .unwrap();
    let unpacked = extract(&package, &dir.path().join("s"), &mut yes()).unwrap();
    assert_eq!(unpacked.files.len(), 2);
}

#[test]
fn names_leaving_the_package_are_refused() {
    for name in [
        "vm/../escape",
        "vm/disks/../../escape",
        "/etc/escape",
        "../escape",
        "vm//escape",
        "vm/./x",
        "elsewhere/x",
        "vm",
        "vm/a/b/c/d/e",
        "vm/C:/x",
        "vm/con.txt",
    ] {
        let raw = Raw::valid(false, &[(name, b"x")]);
        let error = refused(&raw.bytes());
        assert_damaged(error, "");
    }
}

#[test]
fn links_devices_folders_and_extended_headers_are_refused() {
    for kind in *b"1234567xgLK" {
        let mut raw = Raw::valid(false, &[DISK]);
        let block = &mut raw.entries[1].0;
        block[156] = kind;
        block[157..168].copy_from_slice(b"/etc/passwd");
        reseal(block);
        assert_damaged(refused(&raw.bytes()), "not a regular file");
    }
}

#[test]
fn bad_header_blocks_are_refused() {
    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries[1].0[0] ^= 1;
    assert_damaged(refused(&raw.bytes()), "checksum");

    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries[1].0[257..263].copy_from_slice(b"GNUtar");
    reseal(&mut raw.entries[1].0);
    assert_damaged(refused(&raw.bytes()), "ustar");

    assert_damaged(refused(b"not a tar at all"), "too soon");
    assert_damaged(refused(&[]), "too soon");
    assert_damaged(refused(&[0u8; 4 * BLOCK]), "doesn't start with");
}

#[test]
fn checksums_sizes_and_listings_must_match_the_manifest() {
    // A byte changed after the manifest was made.
    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries[1].1[0] ^= 1;
    assert_damaged(refused(&raw.bytes()), "checksum");

    // The manifest gives another size.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.files[1].size += 1;
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "wrong size");

    // A file the manifest doesn't list.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.files.remove(1);
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "doesn't list");

    // A file the manifest lists that isn't there.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.files.push(Listed {
        path: "vm/extra".into(),
        size: 0,
        sha256: hex(&Sha256::digest(b"")),
    });
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "missing");

    // The header's own checksum is checked too.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.files[0].sha256 = hex(&Sha256::digest(b"another header"));
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "header.json doesn't match");

    // Listed twice.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.files.push(manifest.files[1].clone());
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "twice");
}

#[test]
fn the_header_bounds_the_files_and_bytes() {
    // An entry twice.
    let raw = Raw::valid(false, &[DISK, DISK]);
    assert_damaged(refused(&raw.bytes()), "twice");

    // More files than announced.
    let mut raw = Raw::valid(false, &[DISK, ("vm/b", b"b")]);
    let mut header: Header = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header.files = 1;
    header.bytes = 100;
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    assert_damaged(refused(&raw.bytes()), "more files");

    // More bytes than announced.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut header: Header = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header.bytes = 1;
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    assert_damaged(refused(&raw.bytes()), "more data");

    // Fewer.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut header: Header = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header.files = 2;
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    assert_damaged(refused(&raw.bytes()), "fewer files");

    // Template files with no template in the header.
    let raw = Raw::valid(false, &[("template/disk", b"t")]);
    assert_damaged(refused(&raw.bytes()), "template");

    // Too many files, announced.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut header: Header = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header.files = MAX_FILES + 1;
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    assert_damaged(refused(&raw.bytes()), "more than");
}

#[test]
fn the_package_must_start_with_its_header_and_end_with_its_manifest() {
    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries.swap(0, 1);
    assert_damaged(refused(&raw.bytes()), "doesn't start with");

    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries.pop();
    assert_damaged(refused(&raw.bytes()), "no manifest.json");

    let raw = Raw::valid(false, &[DISK]);
    let bytes = raw.bytes();
    assert_damaged(
        refused(&bytes[..bytes.len() - 2 * BLOCK - BLOCK]),
        "too soon",
    );
    assert_damaged(refused(&bytes[..2 * BLOCK + 3]), "too soon");

    let mut raw = Raw::valid(false, &[DISK]);
    raw.push("vm/after", b"late");
    assert_damaged(refused(&raw.bytes()), "follows");

    let mut bytes = Raw::valid(false, &[DISK]).bytes();
    bytes.extend(vec![0u8; MAX_TRAILER as usize + BLOCK]);
    assert_damaged(refused(&bytes), "follows");

    // Zeros a copy added are fine.
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = Raw::valid(false, &[DISK]).bytes();
    bytes.extend([0u8; 10 * BLOCK]);
    bytes.push(0);
    fs::write(dir.path().join("p"), bytes).unwrap();
    extract(&dir.path().join("p"), &dir.path().join("s"), &mut yes()).unwrap();
}

#[test]
fn oversized_headers_and_manifests_are_refused_before_reading() {
    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries[0].0 = ustar::encode(HEADER_NAME, u64::MAX).unwrap().to_vec();
    assert_damaged(refused(&raw.bytes()), "header is too big");

    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries[2].0 = ustar::encode(MANIFEST_NAME, MAX_MANIFEST + 1)
        .unwrap()
        .to_vec();
    assert_damaged(refused(&raw.bytes()), "manifest is too big");

    // An entry claiming more data than the file holds.
    let mut raw = Raw::valid(false, &[DISK]);
    let mut header: Header = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header.bytes = u64::MAX;
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    raw.entries[1].0 = ustar::encode(DISK.0, u64::MAX / 2).unwrap().to_vec();
    assert_damaged(refused(&raw.bytes()), "too soon");
}

#[test]
fn headers_and_manifests_from_elsewhere_are_refused() {
    let mut raw = Raw::valid(false, &[DISK]);
    let json = br#"{"format":2,"something":"new"}"#.to_vec();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    let error = refused(&raw.bytes());
    assert!(matches!(error, PackageError::Newer(2)), "{error}");

    let mut raw = Raw::valid(false, &[DISK]);
    let mut header: serde_json::Value = serde_json::from_slice(&raw.entries[0].1).unwrap();
    header["unexpected"] = serde_json::json!(true);
    let json = serde_json::to_vec(&header).unwrap();
    raw.entries[0] = (
        ustar::encode(HEADER_NAME, json.len() as u64)
            .unwrap()
            .to_vec(),
        json,
    );
    assert_damaged(refused(&raw.bytes()), "header is unreadable");

    let mut raw = Raw::valid(false, &[DISK]);
    let mut manifest = raw.manifest();
    manifest.files.pop();
    manifest.format = 0;
    raw.set_manifest(&manifest);
    assert_damaged(refused(&raw.bytes()), "format 0");

    let mut raw = Raw::valid(false, &[DISK]);
    raw.entries.pop();
    raw.push(MANIFEST_NAME, b"{not json");
    assert_damaged(refused(&raw.bytes()), "manifest is unreadable");
}

#[test]
fn peek_reads_only_the_header() {
    let dir = tempfile::tempdir().unwrap();
    let package = dir.path().join("p");
    // The rest is damaged; peek doesn't look.
    let mut bytes = Raw::valid(true, &[DISK]).bytes();
    bytes.truncate(3 * BLOCK);
    fs::write(&package, bytes).unwrap();
    let header = peek(&package).unwrap();
    assert_eq!(header.vm.name, "Debian");
    assert_eq!(header.template.unwrap().name, "Base");

    fs::write(&package, b"junk").unwrap();
    assert!(matches!(peek(&package), Err(PackageError::Damaged(_))));
}

#[test]
fn a_header_without_spec_or_origin_still_reads() {
    let text = r#"{"format": 1, "vm": {"id": "00000000-0000-0000-0000-000000000007", "name": "Old", "arch": "x86_64"}, "files": 0, "bytes": 0}"#;
    let header: Header = serde_json::from_str(text).unwrap();
    assert_eq!(header.spec, None);
    assert_eq!(header.origin, None);
}

// Property tests (M9.6).

/// Every file under `dir`, as paths relative to it; links are reported as such.
fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(folder) = todo.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            assert!(!kind.is_symlink(), "a link was made: {:?}", entry.path());
            if kind.is_dir() {
                todo.push(entry.path());
            } else {
                out.push(entry.path().strip_prefix(dir).unwrap().to_path_buf());
            }
        }
    }
    out
}

/// Names a hostile package might carry: pieces that climb, are absolute, empty, odd
/// characters or reserved Windows names, joined with slashes and backslashes.
fn hostile_name() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let piece = prop_oneof![
        Just("vm".to_owned()),
        Just("template".to_owned()),
        Just("disks".to_owned()),
        Just("..".to_owned()),
        Just(".".to_owned()),
        Just(String::new()),
        Just("C:".to_owned()),
        Just("con.txt".to_owned()),
        Just("a\\..\\..".to_owned()),
        "[a-z0-9._ -]{1,12}",
        "\\PC{1,6}",
    ];
    (
        prop_oneof![Just(""), Just("/"), Just("vm/"), Just("template/")],
        proptest::collection::vec(piece, 1..6),
    )
        .prop_map(|(start, pieces)| format!("{start}{}", pieces.join("/")))
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(300))]

    #[test]
    fn any_names_unpack_inside_the_staging_folder_or_are_refused(
        names in proptest::collection::vec(hostile_name(), 1..4),
    ) {
        let files: Vec<(&str, &[u8])> = names
            .iter()
            .filter(|name| ustar::encode(name, 1).is_ok())
            .map(|name| (name.as_str(), b"x".as_slice()))
            .collect();
        proptest::prop_assume!(!files.is_empty());
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("p");
        fs::write(&package, Raw::valid(true, &files).bytes()).unwrap();
        let staging = dir.path().join("inside").join("staging");
        fs::create_dir(dir.path().join("inside")).unwrap();
        match extract(&package, &staging, &mut yes()) {
            Ok(unpacked) => {
                let found = walk(&staging);
                proptest::prop_assert_eq!(found.len(), unpacked.files.len());
                for name in &found {
                    proptest::prop_assert!(
                        name.components().all(|c| matches!(c, std::path::Component::Normal(_))),
                        "{:?}", name
                    );
                }
            }
            Err(_) => proptest::prop_assert!(!staging.exists()),
        }
        // Nothing lands beside the staging folder or the package, whatever happened.
        proptest::prop_assert_eq!(fs::read_dir(dir.path().join("inside")).unwrap().count(),
            usize::from(staging.exists()));
        proptest::prop_assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn damaged_packages_are_refused_without_leftovers(
        changes in proptest::collection::vec(
            (proptest::prelude::any::<proptest::sample::Index>(), proptest::prelude::any::<u8>()),
            1..6),
        cut in proptest::prelude::any::<Option<proptest::sample::Index>>(),
    ) {
        let mut bytes = Raw::valid(true, &[DISK, ("template/disk", b"t")]).bytes();
        for (at, value) in changes {
            let at = at.index(bytes.len());
            bytes[at] = value;
        }
        if let Some(cut) = cut {
            bytes.truncate(cut.index(bytes.len()));
        }
        let dir = tempfile::tempdir().unwrap();
        let package = dir.path().join("p");
        fs::write(&package, &bytes).unwrap();
        let _ = peek(&package);
        let staging = dir.path().join("staging");
        match extract(&package, &staging, &mut yes()) {
            // A change in padding or a name's unused bytes can still leave a sound package.
            Ok(unpacked) => proptest::prop_assert_eq!(walk(&staging).len(), unpacked.files.len()),
            Err(_) => proptest::prop_assert!(!staging.exists()),
        }
    }

    #[test]
    fn any_header_block_is_read_or_refused(
        mut block in proptest::collection::vec(proptest::prelude::any::<u8>(), BLOCK),
        sealed in proptest::prelude::any::<bool>(),
        magic in 0_u8..3,
    ) {
        match magic {
            0 => block[257..265].copy_from_slice(b"ustar\x0000"),
            1 => block[257..265].copy_from_slice(b"ustar  \0"),
            _ => {}
        }
        if sealed {
            reseal(&mut block);
        }
        let block: [u8; BLOCK] = block.try_into().unwrap();
        if let Ok(Some(entry)) = ustar::decode_any(&block) {
            proptest::prop_assert!(!entry.name.is_empty());
        }
        let _ = ustar::decode(&block);
    }

    #[test]
    fn names_and_sizes_survive_a_header_block(
        name in "[a-z0-9._-]{1,40}(/[a-z0-9._-]{1,40}){0,4}",
        size in proptest::prelude::any::<u64>(),
    ) {
        if let Ok(block) = ustar::encode(&name, size) {
            let entry = ustar::decode(&block).unwrap().unwrap();
            proptest::prop_assert_eq!(entry.name, name);
            proptest::prop_assert_eq!(entry.size, size);
        }
    }
}
