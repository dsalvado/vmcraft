//! Catalog image downloads through the registry, from a fake server (these tests never
//! reach the internet), and the real publishers' checksum files (ignored: needs it).

// This whole file is test code; clippy.toml's test exemptions only cover #[test] fns.
#![cfg(unix)]
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]

use std::io::Cursor;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine::Engine;
use engine::catalog::{CATALOG, KEYS};
use engine::commands::{CommandError, Registry};
use engine::download::{Fetch, Fetched, Https, published_checksum};
use engine::host::Host;
use serde_json::{Map, Value, json};
use sha2::Digest as _;
use tempfile::TempDir;

fn args(value: Value) -> Map<String, Value> {
    value.as_object().unwrap().clone()
}

/// Debian 13's image, as a few bytes, with its SHA512SUMS.
#[derive(Debug)]
struct Debian;

const IMAGE: &[u8] = b"a tiny stand-in for Debian's cloud image";

impl Fetch for Debian {
    fn get(&self, url: &str, _from: u64) -> Result<Fetched, String> {
        let image = engine::catalog::find("debian-13")
            .unwrap()
            .cloud_image
            .unwrap();
        let body = if url == image.url {
            IMAGE.to_vec()
        } else if url == image.checksums {
            let hash: String = sha2::Sha512::digest(IMAGE)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            format!("{hash}  {}\n", image.file_name()).into_bytes()
        } else {
            return Err("unknown".into());
        };
        Ok(Fetched {
            status: 200,
            host: "cloud.debian.org".into(),
            length: Some(body.len() as u64),
            body: Box::new(Cursor::new(body)),
        })
    }
}

#[test]
fn an_image_is_downloaded_through_commands() {
    let dir = TempDir::new().unwrap();
    let mut engine = Engine::new(Host::empty(dir.path().join("run")));
    engine.host.image_cache = dir.path().join("images");
    engine.set_fetch(Arc::new(Debian));
    let registry = Registry::default();
    let mut run = |id: &str, arguments: Value| registry.run(&mut engine, id, &args(arguments));

    let listed = run("catalog.list", json!({})).unwrap();
    let debian = |listed: &Value| {
        listed["oses"]
            .as_array()
            .unwrap()
            .iter()
            .find(|os| os["id"] == "debian-13")
            .unwrap()
            .clone()
    };
    assert_eq!(debian(&listed)["cached"], Value::Null);

    let started = run("catalog.download", json!({"os": "debian-13"})).unwrap();
    assert_eq!(started["os"], "debian-13");
    let end = Instant::now() + Duration::from_secs(10);
    let done = loop {
        let all = run("catalog.downloads", json!({})).unwrap();
        let state = &all["downloads"][0];
        if state["state"] == "done" {
            break state.clone();
        }
        assert!(
            Instant::now() < end && state["state"] != "failed",
            "{state}"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    let path = done["path"].as_str().unwrap();
    assert!(path.starts_with(dir.path().join("images").to_str().unwrap()));
    assert_eq!(std::fs::read(path).unwrap(), IMAGE);
    let listed = run("catalog.list", json!({})).unwrap();
    assert_eq!(debian(&listed)["cached"], path);

    // Nothing to cancel now; unknown and ISO-only OSes are refused.
    assert!(run("catalog.cancel-download", json!({"os": "debian-13"})).is_err());
    let unknown = run("catalog.download", json!({"os": "beos"})).unwrap_err();
    assert!(
        matches!(unknown, CommandError::BadArguments(_)),
        "{unknown}"
    );
    let windows = run("catalog.download", json!({"os": "windows-11"})).unwrap_err();
    assert!(windows.to_string().contains("ISO"), "{windows}");
}

/// Every catalog image is listed in its publisher's checksum file, fetched as a real
/// download would be. Catches a catalog URL that has gone stale.
#[test]
#[ignore = "needs the internet; run with --ignored"]
fn every_catalog_image_is_in_its_publishers_checksums() {
    let https = Https::default();
    let mut problems = Vec::new();
    for os in CATALOG {
        let Some(image) = os.cloud_image else {
            continue;
        };
        // Signed ones with their signature checked against the pinned key. A dropped
        // connection (publishers' mirrors do, now and then) is tried again twice.
        let mut result = published_checksum(&image, &https);
        for _ in 0..2 {
            match &result {
                Err(why) if why.to_string().starts_with("io:") => {
                    std::thread::sleep(Duration::from_secs(5));
                    result = published_checksum(&image, &https);
                }
                _ => break,
            }
        }
        if let Err(why) = result {
            problems.push(format!("{}: {why}", os.id));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Each pinned key's fingerprint is still the one its publisher gives, on its own
/// site: printed on a page, or (openSUSE) in a key file there.
#[test]
#[ignore = "needs the internet; run with --ignored"]
fn every_pinned_key_is_the_one_its_publisher_gives() {
    use std::io::Read as _;
    let https = Https::default();
    let mut problems = Vec::new();
    for key in KEYS {
        // Some publishers' pages are slow to answer (the Ubuntu wiki can take 20 s), so
        // a network failure is tried again; a page without the key fails at once.
        let fetch = || {
            https.get(key.published, 0).and_then(|fetched| {
                let mut bytes = Vec::new();
                fetched
                    .body
                    .take(4 << 20)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())?;
                Ok(bytes)
            })
        };
        let page = fetch().or_else(|_| fetch()).or_else(|_| fetch());
        let found = match page {
            Ok(bytes) if bytes.starts_with(b"-----BEGIN PGP PUBLIC KEY BLOCK-----") => {
                openpgp_verify::read_keys(&bytes)
                    .is_ok_and(|keys| keys.iter().any(|k| k.fingerprint() == key.fingerprint))
            }
            Ok(bytes) => String::from_utf8_lossy(&bytes)
                .to_uppercase()
                .replace("&NBSP;", "")
                .chars()
                .filter(char::is_ascii_alphanumeric)
                .collect::<String>()
                .contains(key.fingerprint),
            Err(why) => {
                problems.push(format!("{}: {why}", key.name));
                continue;
            }
        };
        if !found {
            problems.push(format!("{}: not on {}", key.name, key.published));
        }
    }
    assert!(problems.is_empty(), "{problems:#?}");
}

/// Bad certificates are refused, and plain HTTP never goes out.
#[test]
#[ignore = "needs the internet; run with --ignored"]
fn only_good_https_is_accepted() {
    let https = Https::default();
    for url in [
        "https://self-signed.badssl.com/",
        "https://expired.badssl.com/",
        "https://wrong.host.badssl.com/",
        "https://untrusted-root.badssl.com/",
    ] {
        assert!(https.get(url, 0).is_err(), "{url} was accepted");
    }
    assert!(https.get("http://example.com/", 0).is_err());
    let good = https.get("https://badssl.com/", 0).map(|f| f.status);
    assert_eq!(good, Ok(200));
}

/// Waits for `os`'s download to finish; returns its path.
fn downloaded(registry: &Registry, engine: &mut Engine, os: &str) -> String {
    let started = Instant::now();
    loop {
        let all = registry
            .run(engine, "catalog.downloads", &args(json!({})))
            .unwrap();
        let state = all["downloads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["os"] == os)
            .cloned()
            .unwrap();
        if state["state"] == "done" {
            return state["path"].as_str().unwrap().to_owned();
        }
        assert!(state["state"] != "failed", "{state}");
        assert!(started.elapsed() < Duration::from_secs(30), "{state}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn cached_images_move_to_a_backup_and_back() {
    let dir = TempDir::new().unwrap();
    let mut engine = Engine::new(Host::empty(dir.path().join("run")));
    engine.set_fetch(Arc::new(Debian));
    let registry = Registry::default();
    let default = engine.host.image_cache_default.clone();
    let run = |engine: &mut Engine, id: &str, arguments: Value| {
        registry.run(engine, id, &args(arguments))
    };
    run(&mut engine, "catalog.download", json!({"os": "debian-13"})).unwrap();
    downloaded(&registry, &mut engine, "debian-13");

    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert_eq!(images["chosen"], false);
    assert_eq!(images["available"], true);
    assert_eq!(images["bytes"], IMAGE.len());
    assert_eq!(images["images"][0]["os"], "debian-13");

    // Choosing another folder moves the image there and is saved in the settings.
    let big = dir.path().join("big-disk/images");
    let set = run(
        &mut engine,
        "catalog.set-image-cache",
        json!({"folder": big}),
    )
    .unwrap();
    assert_eq!(set["moved"], json!(["debian-13"]));
    assert_eq!(set["chosen"], true);
    assert_eq!(engine.host.image_cache, big);
    let settings = std::fs::read_to_string(&engine.host.settings).unwrap();
    assert!(settings.contains("big-disk"), "{settings}");
    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert!(
        images["images"][0]["path"]
            .as_str()
            .unwrap()
            .starts_with(big.to_str().unwrap())
    );

    // Out to a backup and back.
    let backup = dir.path().join("backup");
    std::fs::create_dir(&backup).unwrap();
    let both = json!({"os": "debian-13", "folder": backup});
    run(&mut engine, "catalog.archive-image", both.clone()).unwrap();
    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert_eq!(images["bytes"], 0);
    run(&mut engine, "catalog.restore-image", both).unwrap();
    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert_eq!(images["bytes"], IMAGE.len());

    // A chosen folder that goes missing (its drive unplugged) stops downloads.
    std::fs::rename(&big, dir.path().join("unplugged")).unwrap();
    let missing = run(&mut engine, "catalog.download", json!({"os": "debian-13"})).unwrap_err();
    assert!(
        matches!(&missing, CommandError::Failed(why) if why.contains("drive connected")),
        "{missing:?}"
    );
    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert_eq!(images["available"], false);
    std::fs::rename(dir.path().join("unplugged"), &big).unwrap();

    // Back to the default folder, moving the image with it; then deleted.
    let set = run(&mut engine, "catalog.set-image-cache", json!({})).unwrap();
    assert_eq!(set["moved"], json!(["debian-13"]));
    assert_eq!(set["chosen"], false);
    assert_eq!(engine.host.image_cache, default);
    let freed = run(
        &mut engine,
        "catalog.remove-image",
        json!({"os": "debian-13"}),
    )
    .unwrap();
    assert_eq!(freed["freed"], IMAGE.len());
    let images = run(&mut engine, "catalog.images", json!({})).unwrap();
    assert_eq!(images["images"], json!([]));

    // Relative folders are refused.
    let relative = run(
        &mut engine,
        "catalog.set-image-cache",
        json!({"folder": "images"}),
    )
    .unwrap_err();
    assert!(
        matches!(relative, CommandError::BadArguments(_)),
        "{relative:?}"
    );
}
