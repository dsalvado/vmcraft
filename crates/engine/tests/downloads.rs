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
use engine::catalog::CATALOG;
use engine::commands::{CommandError, Registry};
use engine::download::{Fetch, Fetched, Https, find_checksum};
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
    use std::io::Read as _;
    let https = Https::default();
    let mut problems = Vec::new();
    for os in CATALOG {
        let Some(image) = os.cloud_image else {
            continue;
        };
        let result = https.get(image.checksums, 0).and_then(|fetched| {
            if fetched.status != 200 {
                return Err(format!("HTTP {}", fetched.status));
            }
            let mut text = String::new();
            fetched
                .body
                .take(1 << 20)
                .read_to_string(&mut text)
                .map_err(|e| e.to_string())?;
            find_checksum(&text, image.file_name(), image.checksum)
        });
        if let Err(why) = result {
            problems.push(format!("{}: {why}", os.id));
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
