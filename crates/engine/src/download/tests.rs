#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::time::Instant;

use sha2::Digest as _;
use spec::{Arch, GuestFamily};

use super::*;
use crate::catalog::Os;

const IMAGE_URL: &str = "https://mirror.example/images/test-cloud.qcow2";
const SUMS_URL: &str = "https://publisher.example/images/SHA256SUMS";

/// One URL's answer.
#[derive(Clone)]
struct Route {
    status: u16,
    /// Who answers (another host: a redirect).
    host: String,
    body: Vec<u8>,
    /// Whether a Range request gets 206 and the rest.
    ranges: bool,
    /// Never ends: zeros, slowly, for cancelling.
    endless: bool,
}

#[derive(Default, Debug)]
struct Server {
    routes: Mutex<HashMap<String, RouteBox>>,
    gets: Mutex<Vec<(String, u64)>>,
}

#[derive(Clone)]
struct RouteBox(Route);

impl std::fmt::Debug for RouteBox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Route")
    }
}

impl Server {
    fn route(&self, url: &str, route: Route) {
        self.routes
            .lock()
            .unwrap()
            .insert(url.into(), RouteBox(route));
    }

    fn gets(&self, url: &str) -> Vec<u64> {
        self.gets
            .lock()
            .unwrap()
            .iter()
            .filter(|(u, _)| u == url)
            .map(|(_, from)| *from)
            .collect()
    }
}

struct Endless;

impl Read for Endless {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        std::thread::sleep(Duration::from_millis(2));
        let n = buffer.len().min(1024);
        buffer[..n].fill(0);
        Ok(n)
    }
}

impl Fetch for Server {
    fn get(&self, url: &str, from: u64) -> Result<Fetched, String> {
        self.gets.lock().unwrap().push((url.into(), from));
        let Some(RouteBox(route)) = self.routes.lock().unwrap().get(url).cloned() else {
            return Err("no route to host".into());
        };
        if route.endless {
            return Ok(Fetched {
                status: 200,
                host: route.host,
                length: None,
                body: Box::new(Endless),
            });
        }
        let (status, body) = if from > 0 && route.ranges && route.status == 200 {
            (206, route.body[from as usize..].to_vec())
        } else {
            (route.status, route.body)
        };
        Ok(Fetched {
            status,
            host: route.host,
            length: Some(body.len() as u64),
            body: Box::new(io::Cursor::new(body)),
        })
    }
}

fn image(bytes: &[u8]) -> Route {
    Route {
        status: 200,
        host: "mirror.example".into(),
        body: bytes.to_vec(),
        ranges: true,
        endless: false,
    }
}

fn sums(text: String) -> Route {
    Route {
        status: 200,
        host: "publisher.example".into(),
        body: text.into_bytes(),
        ranges: false,
        endless: false,
    }
}

fn sha256(bytes: &[u8]) -> String {
    hex(&sha2::Sha256::digest(bytes))
}

fn os(compression: Compression) -> &'static Os {
    let url = match compression {
        Compression::None => IMAGE_URL,
        Compression::Xz => "https://mirror.example/images/test-cloud.qcow2.xz",
    };
    Box::leak(Box::new(Os {
        id: "test-os",
        name: "Test OS",
        family: GuestFamily::Linux,
        arch: Arch::X86_64,
        cpus: 1,
        memory_mib: 512,
        min_memory_mib: 256,
        disk_gib: 8,
        firmware: "uefi",
        tpm: false,
        cloud_image: Some(CloudImage {
            url,
            checksums: SUMS_URL,
            checksum: Checksum::Sha256,
            compression,
            signature: Signature::None,
        }),
    }))
}

fn wait(download: &Download) -> State {
    let end = Instant::now() + Duration::from_secs(10);
    while !download.finished() {
        assert!(
            Instant::now() < end,
            "never finished: {:?}",
            download.state()
        );
        std::thread::sleep(Duration::from_millis(2));
    }
    download.state()
}

/// A server with the image and its checksum, and a cache.
fn setup(bytes: &[u8]) -> (Arc<Server>, tempfile::TempDir) {
    let server = Arc::new(Server::default());
    server.route(IMAGE_URL, image(bytes));
    server.route(
        SUMS_URL,
        sums(format!(
            "{} *other.img\n{}  test-cloud.qcow2\n",
            sha256(b"x"),
            sha256(bytes)
        )),
    );
    (server, tempfile::tempdir().unwrap())
}

#[test]
fn an_image_is_downloaded_verified_and_then_reused() {
    let bytes: Vec<u8> = (0..700_000u32).map(|n| (n % 251) as u8).collect();
    let (server, cache) = setup(&bytes);
    let os = os(Compression::None);
    let downloads = Downloads::default();
    let download = downloads.start(os, cache.path(), server.clone()).unwrap();
    let State::Done { path, note } = wait(&download) else {
        panic!("{:?}", download.state())
    };
    assert_eq!(note, None);
    assert_eq!(path, cache.path().join("test-os/test-cloud.qcow2"));
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(cached(os, cache.path()), Some(path.clone()));
    assert!(!cache.path().join("test-os/test-cloud.qcow2.part").exists());
    assert_eq!(download.to_json()["state"], "done");

    // Again: the checksum is read, the image isn't.
    let again = downloads.start(os, cache.path(), server.clone()).unwrap();
    let state = wait(&again);
    assert!(matches!(state, State::Done { note: None, .. }), "{state:?}");
    assert_eq!(server.gets(IMAGE_URL).len(), 1);
    assert_eq!(server.gets(SUMS_URL).len(), 2);

    // Offline: the verified image is used, and the note says why.
    server.routes.lock().unwrap().clear();
    let offline = downloads.start(os, cache.path(), server.clone()).unwrap();
    let State::Done { note, .. } = wait(&offline) else {
        panic!("{:?}", offline.state())
    };
    assert!(note.unwrap().contains("may not be the newest"));

    // A newer image published: downloaded again.
    let newer = b"a newer image".to_vec();
    server.route(IMAGE_URL, image(&newer));
    server.route(
        SUMS_URL,
        sums(format!("{}  test-cloud.qcow2\n", sha256(&newer))),
    );
    let updated = downloads.start(os, cache.path(), server.clone()).unwrap();
    assert!(matches!(wait(&updated), State::Done { .. }));
    assert_eq!(fs::read(&path).unwrap(), newer);
}

#[test]
fn a_part_left_from_before_is_resumed() {
    let bytes: Vec<u8> = (0..100_000u32).map(|n| (n % 13) as u8).collect();
    let (server, cache) = setup(&bytes);
    let folder = cache.path().join("test-os");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("test-cloud.qcow2.part"), &bytes[..40_000]).unwrap();
    let download = Downloads::default()
        .start(os(Compression::None), cache.path(), server.clone())
        .unwrap();
    assert!(matches!(wait(&download), State::Done { .. }));
    assert_eq!(server.gets(IMAGE_URL), [40_000]);
    assert_eq!(fs::read(folder.join("test-cloud.qcow2")).unwrap(), bytes);

    // A server that ignores ranges sends it all again: started over, not appended.
    let (server, cache) = setup(&bytes);
    let mut whole = image(&bytes);
    whole.ranges = false;
    server.route(IMAGE_URL, whole);
    let folder = cache.path().join("test-os");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("test-cloud.qcow2.part"), b"junk").unwrap();
    let download = Downloads::default()
        .start(os(Compression::None), cache.path(), server)
        .unwrap();
    assert!(
        matches!(wait(&download), State::Done { .. }),
        "{:?}",
        download.state()
    );
    assert_eq!(fs::read(folder.join("test-cloud.qcow2")).unwrap(), bytes);
}

#[test]
fn nothing_unverified_is_kept() {
    // The mirror sends something else: deleted.
    let (server, cache) = setup(b"the real image");
    server.route(IMAGE_URL, image(b"a tampered image"));
    let os = os(Compression::None);
    let download = Downloads::default()
        .start(os, cache.path(), server)
        .unwrap();
    let State::Failed(why) = wait(&download) else {
        panic!("{:?}", download.state())
    };
    assert!(why.contains("doesn't match"), "{why}");
    let folder = cache.path().join("test-os");
    assert!(!folder.join("test-cloud.qcow2.part").exists());
    assert!(!folder.join("test-cloud.qcow2").exists());
    assert_eq!(cached(os, cache.path()), None);
}

#[test]
fn the_checksums_must_come_from_the_publisher() {
    type Change = Box<dyn Fn(&Server)>;
    let cases: [(&str, Change); 4] = [
        (
            "not the publisher's",
            Box::new(|s: &Server| {
                let mut moved = sums(format!("{}  test-cloud.qcow2\n", sha256(b"i")));
                moved.host = "mirror.example".into();
                s.route(SUMS_URL, moved);
            }),
        ),
        (
            "HTTP 404",
            Box::new(|s: &Server| {
                let mut gone = sums(String::new());
                gone.status = 404;
                s.route(SUMS_URL, gone);
            }),
        ),
        (
            "doesn't list",
            Box::new(|s: &Server| s.route(SUMS_URL, sums("nothing here\n".into()))),
        ),
        (
            "larger than 1 MiB",
            Box::new(|s: &Server| s.route(SUMS_URL, sums("#".repeat(2 << 20)))),
        ),
    ];
    for (says, change) in cases {
        let (server, cache) = setup(b"i");
        change(&server);
        let download = Downloads::default()
            .start(os(Compression::None), cache.path(), server.clone())
            .unwrap();
        let State::Failed(why) = wait(&download) else {
            panic!("{says}: {:?}", download.state())
        };
        assert!(why.contains(says), "{why}");
        assert!(
            server.gets(IMAGE_URL).is_empty(),
            "no image without a checksum"
        );
    }
}

#[test]
fn failed_downloads_say_why_and_keep_what_resumes() {
    let (server, cache) = setup(b"image");
    let mut refused = image(b"");
    refused.status = 403;
    server.route(IMAGE_URL, refused);
    let download = Downloads::default()
        .start(os(Compression::None), cache.path(), server)
        .unwrap();
    let State::Failed(why) = wait(&download) else {
        panic!()
    };
    assert!(why.contains("HTTP 403"), "{why}");

    // Windows has no image to download.
    let windows = crate::catalog::find("windows-11").unwrap();
    let cache = tempfile::tempdir().unwrap();
    let refused = Downloads::default()
        .start(windows, cache.path(), Arc::new(Server::default()))
        .unwrap_err();
    assert!(refused.contains("installer ISO"), "{refused}");
}

#[test]
fn a_download_can_be_cancelled_and_runs_once_per_os() {
    let (server, cache) = setup(b"image");
    server.route(
        IMAGE_URL,
        Route {
            endless: true,
            ..image(b"")
        },
    );
    let downloads = Downloads::default();
    let os = os(Compression::None);
    let download = downloads.start(os, cache.path(), server.clone()).unwrap();
    let end = Instant::now() + Duration::from_secs(10);
    while !matches!(download.state(), State::Downloading { done, .. } if done > 0) {
        assert!(Instant::now() < end);
        std::thread::sleep(Duration::from_millis(2));
    }
    // A second start gives the same download.
    let same = downloads.start(os, cache.path(), server).unwrap();
    assert!(Arc::ptr_eq(&download, &same));
    download.cancel();
    assert_eq!(download.state(), State::Cancelled);
    let part = cache.path().join("test-os/test-cloud.qcow2.part");
    let end = Instant::now() + Duration::from_secs(10);
    while part.exists() {
        assert!(Instant::now() < end, "the part was never deleted");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(download.state(), State::Cancelled);
    assert_eq!(downloads.all().len(), 1);
}

#[test]
fn xz_images_are_unpacked() {
    let unpacked: Vec<u8> = (0..300_000u32).map(|n| (n % 7) as u8).collect();
    let mut packed = Vec::new();
    lzma_rs::xz_compress(&mut io::Cursor::new(&unpacked), &mut packed).unwrap();
    let server = Arc::new(Server::default());
    let url = "https://mirror.example/images/test-cloud.qcow2.xz";
    server.route(url, image(&packed));
    server.route(
        SUMS_URL,
        sums(format!(
            "SHA256 (test-cloud.qcow2.xz) = {}\n",
            sha256(&packed)
        )),
    );
    let cache = tempfile::tempdir().unwrap();
    let download = Downloads::default()
        .start(os(Compression::Xz), cache.path(), server)
        .unwrap();
    let State::Done { path, .. } = wait(&download) else {
        panic!("{:?}", download.state())
    };
    assert_eq!(path, cache.path().join("test-os/test-cloud.qcow2"));
    assert_eq!(fs::read(&path).unwrap(), unpacked);
    assert!(
        !cache
            .path()
            .join("test-os/test-cloud.qcow2.xz.part")
            .exists()
    );

    // Not xz at all, though the checksum matches: fails, leaving nothing.
    let server = Arc::new(Server::default());
    server.route(url, image(b"not xz"));
    server.route(
        SUMS_URL,
        sums(format!(
            "SHA256 (test-cloud.qcow2.xz) = {}\n",
            sha256(b"not xz")
        )),
    );
    let cache = tempfile::tempdir().unwrap();
    let download = Downloads::default()
        .start(os(Compression::Xz), cache.path(), server)
        .unwrap();
    let State::Failed(why) = wait(&download) else {
        panic!()
    };
    assert!(why.contains("unpacked"), "{why}");
    let left: Vec<_> = fs::read_dir(cache.path().join("test-os"))
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .filter(|name| name != ".lock")
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

#[test]
fn checksum_files_of_every_kind_are_read() {
    let a = "a".repeat(64);
    let b = "b".repeat(64);
    let gnu = format!("{a}  one.img\n{b} *two.img\n");
    assert_eq!(
        find_checksum(&gnu, "one.img", Checksum::Sha256),
        Ok(vec![0xaa; 32])
    );
    assert_eq!(
        find_checksum(&gnu, "two.img", Checksum::Sha256),
        Ok(vec![0xbb; 32])
    );
    let fedora = format!(
        "-----BEGIN PGP SIGNED MESSAGE-----\nHash: SHA256\n\n# one.img: 5 bytes\nSHA256 (one.img) = {a}\n-----BEGIN PGP SIGNATURE-----\nxyz\n"
    );
    assert_eq!(
        find_checksum(&fedora, "one.img", Checksum::Sha256),
        Ok(vec![0xaa; 32])
    );
    let sha512 = format!("{}  one.img\n", "c".repeat(128));
    assert_eq!(
        find_checksum(&sha512, "one.img", Checksum::Sha512),
        Ok(vec![0xcc; 64])
    );
    // The wrong length, a prefix of another name, bad hex: not this file's.
    assert!(find_checksum(&sha512, "one.img", Checksum::Sha256).is_err());
    assert!(find_checksum(&gnu, "one", Checksum::Sha256).is_err());
    let bad = format!("{}  one.img\n", "z".repeat(64));
    assert!(find_checksum(&bad, "one.img", Checksum::Sha256).is_err());
    // Listed twice alike is fine; differently isn't.
    let twice = format!("{a}  one.img\n{a}  one.img\n");
    assert!(find_checksum(&twice, "one.img", Checksum::Sha256).is_ok());
    let conflict = format!("{a}  one.img\nSHA256 (one.img) = {b}\n");
    assert!(
        find_checksum(&conflict, "one.img", Checksum::Sha256)
            .unwrap_err()
            .contains("twice")
    );
    assert_eq!(host_of("https://dl.example.org/a/b"), "dl.example.org");
    assert_eq!(host_of("https://dl.example.org:8443/a"), "dl.example.org");
    assert_eq!(host_of("https://dl.example.org"), "dl.example.org");
}

/// The real AlmaLinux 10 and Fedora 45 checksum files and signatures (the openpgp-verify
/// crate's fixtures, from 10 Dec 2026), served from the publishers' hosts.
mod signed {
    use super::*;

    /// After the fixtures' signatures were made.
    const NOW: u64 = 1_797_000_000;
    const ALMA_SUMS: &[u8] = include_bytes!("../../../openpgp-verify/tests/data/alma-CHECKSUM");
    const ALMA_SIG: &[u8] = include_bytes!("../../../openpgp-verify/tests/data/alma-CHECKSUM.asc");
    const FEDORA_SUMS: &[u8] = include_bytes!("../../../openpgp-verify/tests/data/fedora-CHECKSUM");

    fn file(host: &str, body: &[u8]) -> Route {
        Route {
            status: 200,
            host: host.into(),
            body: body.to_vec(),
            ranges: false,
            endless: false,
        }
    }

    /// The hash a checksum file gives `name`, read plainly.
    fn listed(text: &[u8], name: &str) -> Vec<u8> {
        let text = String::from_utf8_lossy(text);
        find_checksum(&text, name, Checksum::Sha256).unwrap()
    }

    fn alma() -> (CloudImage, &'static str, Arc<Server>) {
        let image = crate::catalog::find("almalinux-10")
            .unwrap()
            .cloud_image
            .unwrap();
        let Signature::Detached { url, .. } = image.signature else {
            panic!("AlmaLinux signs detached");
        };
        let server = Arc::new(Server::default());
        server.route(image.checksums, file("repo.almalinux.org", ALMA_SUMS));
        server.route(url, file("repo.almalinux.org", ALMA_SIG));
        (image, url, server)
    }

    #[test]
    fn a_detached_signature_is_checked() {
        let (image, url, server) = alma();
        assert_eq!(
            published_checksum_at(&image, server.as_ref(), NOW).unwrap(),
            listed(ALMA_SUMS, image.file_name())
        );

        // Changed, unsigned, or signed from elsewhere: refused.
        let changed = String::from_utf8_lossy(ALMA_SUMS).replacen('b', "c", 1);
        server.route(
            image.checksums,
            file("repo.almalinux.org", changed.as_bytes()),
        );
        let refused = published_checksum_at(&image, server.as_ref(), NOW).unwrap_err();
        assert!(
            refused.contains("signature by AlmaLinux OS 10 failed"),
            "{refused}"
        );
        server.route(image.checksums, file("repo.almalinux.org", ALMA_SUMS));

        let mut missing = file("repo.almalinux.org", b"");
        missing.status = 404;
        server.route(url, missing);
        let refused = published_checksum_at(&image, server.as_ref(), NOW).unwrap_err();
        assert!(
            refused.contains("its signature") && refused.contains("404"),
            "{refused}"
        );

        server.route(url, file("mirror.example", ALMA_SIG));
        let refused = published_checksum_at(&image, server.as_ref(), NOW).unwrap_err();
        assert!(refused.contains("not the publisher's"), "{refused}");

        // Another publisher's good signature doesn't do either.
        let ubuntu = include_bytes!("../../../openpgp-verify/tests/data/ubuntu-SHA256SUMS.gpg");
        server.route(url, file("repo.almalinux.org", ubuntu));
        assert!(published_checksum_at(&image, server.as_ref(), NOW).is_err());
    }

    #[test]
    fn only_the_signed_text_of_a_clear_signed_file_is_used() {
        let image = crate::catalog::find("fedora-45")
            .unwrap()
            .cloud_image
            .unwrap();
        let server = Arc::new(Server::default());
        let host = "dl.fedoraproject.org";
        server.route(image.checksums, file(host, FEDORA_SUMS));
        let real = published_checksum_at(&image, server.as_ref(), NOW).unwrap();
        assert_eq!(real, listed(FEDORA_SUMS, image.file_name()));

        // A line slipped in before the signed part is never read.
        let forged = format!("SHA256 ({}) = {}\n", image.file_name(), "ab".repeat(32));
        let mut padded = forged.clone().into_bytes();
        padded.extend_from_slice(FEDORA_SUMS);
        server.route(image.checksums, file(host, &padded));
        assert_eq!(
            published_checksum_at(&image, server.as_ref(), NOW).unwrap(),
            real
        );

        // Without its signature, the file is refused.
        server.route(image.checksums, file(host, forged.as_bytes()));
        let refused = published_checksum_at(&image, server.as_ref(), NOW).unwrap_err();
        assert!(
            refused.contains("signature by Fedora (45) failed"),
            "{refused}"
        );
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(1500))]

    // M9.6: a publisher's checksum file is read only from its own host, but is still
    // outside input: any text gives a checksum of the right length or a reason.
    #[test]
    fn any_checksum_file_is_read_or_refused(
        text in "\\PC{0,300}",
        lines in proptest::collection::vec(
            ("(SHA256|SHA512|sha256|)", "[ *()=]{0,3}", "[ -~]{0,20}", "[0-9a-fA-F]{0,130}"),
            0..6),
        file in "[a-z0-9.-]{0,12}",
    ) {
        let shaped: String = lines
            .iter()
            .map(|(kind, sep, name, sum)| format!("{kind}{sep}{name}{sep}{sum}\n{sum}  {name}\n"))
            .collect();
        for checksum in [Checksum::Sha256, Checksum::Sha512] {
            let want = if matches!(checksum, Checksum::Sha256) { 32 } else { 64 };
            for input in [&text, &shaped] {
                if let Ok(sum) = find_checksum(input, &file, checksum) {
                    proptest::prop_assert_eq!(sum.len(), want);
                }
            }
        }
    }
}
