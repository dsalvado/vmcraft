//! Downloading the catalog's cloud images (M5.2), into the image cache.
//!
//! Only the catalog's own URLs, only over HTTPS (certificates checked against the OS's
//! trust store), and nothing is used before it is verified:
//!
//! 1. The publisher's checksum file is read (at most 1 MiB) from the publisher's own
//!    host: a redirect to another host is refused, so a mirror can't vouch for itself.
//!    When the publisher signs it (M5.2b), the signature is checked against the key
//!    pinned in the catalog first, and only what was signed is used: a checksum file
//!    whose signature is missing or doesn't check out is refused.
//! 2. An image already in the cache with that checksum is used as it is. Without the
//!    checksum file (offline), an image verified before is used, and the reply says so.
//! 3. Otherwise the image is downloaded (mirrors are fine, since it is verified) into a
//!    `.part` file, resumed with a Range request when one is left from before, and
//!    bounded in size.
//! 4. Its SHA-256 or SHA-512 must match; if not, it is deleted.
//! 5. An xz image (FreeBSD's) is unpacked, bounded too, and the compressed file deleted.
//!
//! Nothing fetched is ever run. Each OS has one download at a time, on a thread of its
//! own; `catalog.downloads` reports progress and `catalog.cancel-download` stops one.
//! A file lock keeps two vmcraft processes from writing the same image.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::catalog::{Checksum, CloudImage, Compression, Os, Signature, SigningKey};

/// The largest image download accepted.
pub const MAX_IMAGE_BYTES: u64 = 8 << 30;
/// The largest an xz image may unpack to.
pub const MAX_UNPACKED_BYTES: u64 = 64 << 30;
/// The largest checksum file read.
const MAX_CHECKSUMS: u64 = 1 << 20;
/// How much is read at a time.
const CHUNK: usize = 256 * 1024;

/// A response, as the downloader needs it.
pub struct Fetched {
    pub status: u16,
    /// The host that answered, after any redirects.
    pub host: String,
    /// The body's length, if the server said.
    pub length: Option<u64>,
    pub body: Box<dyn Read + Send>,
}

/// Something that fetches URLs: HTTPS for real ([`Https`]), a fake in tests.
pub trait Fetch: Send + Sync + std::fmt::Debug {
    /// GETs `url`, from byte `from` on when it isn't 0 (a Range request).
    fn get(&self, url: &str, from: u64) -> Result<Fetched, String>;
}

/// The real thing: HTTPS only, through rustls, trusting the OS's own certificates
/// (read once, at the first download).
#[derive(Default)]
pub struct Https {
    agent: std::sync::OnceLock<Result<ureq::Agent, String>>,
}

impl std::fmt::Debug for Https {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Https")
    }
}

impl Https {
    fn agent(&self) -> Result<&ureq::Agent, String> {
        self.agent
            .get_or_init(|| {
                let native = rustls_native_certs::load_native_certs();
                let roots: Vec<ureq::tls::Certificate<'static>> = native
                    .certs
                    .iter()
                    .map(|der| ureq::tls::Certificate::from_der(der.as_ref()).to_owned())
                    .collect();
                if roots.is_empty() {
                    return Err(
                        "this computer's trusted certificates couldn't be read (is ca-certificates installed?)"
                            .into(),
                    );
                }
                // ring, though rustls 0.23.48 deprecates it for lacking post-quantum key
                // exchange: its replacement, aws-lc-rs, builds a C library with CMake under
                // the OpenSSL licence, which the licence check refuses. What is fetched is
                // public and checked against the publisher's checksum, so the session's
                // secrecy isn't what protects it.
                #[allow(deprecated)]
                let provider = rustls::crypto::ring::default_provider();
                let tls = ureq::tls::TlsConfig::builder()
                    .root_certs(ureq::tls::RootCerts::new_with_certs(&roots))
                    .unversioned_rustls_crypto_provider(Arc::new(provider))
                    .build();
                Ok(ureq::Agent::config_builder()
                    .https_only(true)
                    .max_redirects(10)
                    .http_status_as_error(false)
                    .timeout_connect(Some(Duration::from_secs(30)))
                    .timeout_recv_response(Some(Duration::from_secs(60)))
                    .user_agent(format!(
                        "{}/{}",
                        vm_core::branding::DIR_NAME,
                        env!("CARGO_PKG_VERSION")
                    ))
                    .tls_config(tls)
                    .build()
                    .new_agent())
            })
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl Fetch for Https {
    fn get(&self, url: &str, from: u64) -> Result<Fetched, String> {
        use ureq::ResponseExt as _;
        if !url.starts_with("https://") {
            return Err(format!("{url} isn't HTTPS"));
        }
        let mut request = self.agent()?.get(url);
        if from > 0 {
            request = request.header("Range", format!("bytes={from}-"));
        }
        let response = request.call().map_err(|e| e.to_string())?;
        let status = response.status().as_u16();
        let host = response.get_uri().host().unwrap_or_default().to_owned();
        let length = response
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse().ok());
        Ok(Fetched {
            status,
            host,
            length,
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

/// The host part of an `https://` URL.
fn host_of(url: &str) -> &str {
    let rest = url.strip_prefix("https://").unwrap_or(url);
    let end = rest.find(['/', ':', '?', '#']).unwrap_or(rest.len());
    rest.get(..end).unwrap_or(rest)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    text.as_bytes()
        .chunks(2)
        .map(|pair| {
            let pair = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(pair, 16).ok()
        })
        .collect()
}

/// The checksum a publisher's checksum file gives `file`: lines as `hash  file`,
/// `hash *file`, or `SHA256 (file) = hash` (BSD style; Fedora's file is clear-signed
/// around them). Other lines are ignored; one file listed with two different hashes is
/// refused.
pub fn find_checksum(text: &str, file: &str, checksum: Checksum) -> Result<Vec<u8>, String> {
    let (tag, hex_len) = match checksum {
        Checksum::Sha256 => ("SHA256", 64),
        Checksum::Sha512 => ("SHA512", 128),
    };
    let mut found: Option<Vec<u8>> = None;
    for line in text.lines().take(100_000) {
        let line = line.trim();
        let entry = match line.strip_prefix(tag) {
            Some(rest) => rest
                .trim_start()
                .strip_prefix('(')
                .and_then(|rest| rest.rsplit_once(") = "))
                .map(|(name, hash)| (name, hash.trim())),
            None => line.split_once(char::is_whitespace).map(|(hash, name)| {
                let name = name.trim_start();
                (name.strip_prefix('*').unwrap_or(name), hash)
            }),
        };
        let Some((name, hash)) = entry else {
            continue;
        };
        if name != file || hash.len() != hex_len {
            continue;
        }
        let Some(bytes) = unhex(hash) else {
            continue;
        };
        match &found {
            Some(earlier) if *earlier != bytes => {
                return Err(format!("it lists {file} twice, with different checksums"));
            }
            _ => found = Some(bytes),
        }
    }
    found.ok_or_else(|| format!("it doesn't list {file}"))
}

/// Where a download is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum State {
    /// Reading the publisher's checksums.
    Checking,
    Downloading {
        done: u64,
        total: Option<u64>,
    },
    Verifying,
    Unpacking,
    /// The verified image, and a note (it is the one from before, unchecked today).
    Done {
        path: PathBuf,
        note: Option<String>,
    },
    Failed(String),
    Cancelled,
}

/// One OS's download.
#[derive(Debug)]
pub struct Download {
    os: &'static str,
    state: Mutex<State>,
    cancel: AtomicBool,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Download {
    pub fn state(&self) -> State {
        lock(&self.state).clone()
    }

    pub fn finished(&self) -> bool {
        matches!(
            self.state(),
            State::Done { .. } | State::Failed(_) | State::Cancelled
        )
    }

    /// Stops it; what was downloaded is deleted.
    pub fn cancel(&self) {
        if !self.finished() {
            self.cancel.store(true, Ordering::SeqCst);
            *lock(&self.state) = State::Cancelled;
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn set(&self, state: State) {
        let mut current = lock(&self.state);
        // A cancelled download stays cancelled, whatever its thread was doing.
        if *current != State::Cancelled {
            *current = state;
        }
    }

    pub fn to_json(&self) -> Value {
        let mut report = json!({"os": self.os});
        let fields = match self.state() {
            State::Checking => json!({"state": "checking"}),
            State::Downloading { done, total } => {
                json!({"state": "downloading", "done": done, "total": total})
            }
            State::Verifying => json!({"state": "verifying"}),
            State::Unpacking => json!({"state": "unpacking"}),
            State::Done { path, note } => json!({"state": "done", "path": path, "note": note}),
            State::Failed(why) => json!({"state": "failed", "why": why}),
            State::Cancelled => json!({"state": "cancelled"}),
        };
        if let (Some(report), Some(fields)) = (report.as_object_mut(), fields.as_object()) {
            report.extend(fields.clone());
        }
        report
    }
}

/// Every OS's latest download.
#[derive(Debug, Clone, Default)]
pub struct Downloads(Arc<Mutex<HashMap<&'static str, Arc<Download>>>>);

impl Downloads {
    /// Starts downloading `os`'s cloud image into `cache`, or gives the download already
    /// running for it.
    pub fn start(
        &self,
        os: &'static Os,
        cache: &Path,
        fetch: Arc<dyn Fetch>,
    ) -> Result<Arc<Download>, String> {
        let image = os.cloud_image.ok_or_else(|| {
            format!(
                "{} has no image to download: use its installer ISO.",
                os.name
            )
        })?;
        let mut all = lock(&self.0);
        if let Some(running) = all.get(os.id).filter(|d| !d.finished()) {
            return Ok(Arc::clone(running));
        }
        let download = Arc::new(Download {
            os: os.id,
            state: Mutex::new(State::Checking),
            cancel: AtomicBool::new(false),
        });
        all.insert(os.id, Arc::clone(&download));
        drop(all);
        let followed = Arc::clone(&download);
        let folder = cache.join(os.id);
        let spawned = std::thread::Builder::new()
            .name("download".into())
            .spawn(move || {
                let end = run(&image, &folder, fetch.as_ref(), &followed);
                followed.set(end);
            });
        if let Err(e) = spawned {
            download.set(State::Failed(format!("couldn't start a thread: {e}")));
        }
        Ok(download)
    }

    pub fn of(&self, os: &str) -> Option<Arc<Download>> {
        lock(&self.0).get(os).cloned()
    }

    /// Every download, by OS id.
    pub fn all(&self) -> Vec<Arc<Download>> {
        let mut all: Vec<_> = lock(&self.0).values().cloned().collect();
        all.sort_by_key(|d| d.os);
        all
    }
}

/// The image's name in the cache: the published name, without `.xz`.
pub(crate) fn image_name(image: &CloudImage) -> &'static str {
    let name = image.file_name();
    match image.compression {
        Compression::Xz => name.strip_suffix(".xz").unwrap_or(name),
        Compression::None => name,
    }
}

/// The verified image of `os` in `cache`, if there is one.
pub fn cached(os: &Os, cache: &Path) -> Option<PathBuf> {
    let image = os.cloud_image?;
    let folder = cache.join(os.id);
    let path = folder.join(image_name(&image));
    (path.is_file() && record_path(&folder, &image).is_file()).then_some(path)
}

pub(crate) fn record_path(folder: &Path, image: &CloudImage) -> PathBuf {
    folder.join(format!("{}.verified", image_name(image)))
}

/// What the record of a verified image says: `sha256:<hex>`.
pub(crate) fn record_text(image: &CloudImage, hash: &[u8]) -> String {
    format!("{}:{}\n", image.checksum.as_str(), hex(hash))
}

/// Reads a small file (a checksum file, a signature) from the publisher's own host.
fn fetch_small(url: &str, fetch: &dyn Fetch) -> Result<Vec<u8>, String> {
    let fetched = fetch.get(url, 0)?;
    if fetched.status != 200 {
        return Err(format!("its server answered HTTP {}", fetched.status));
    }
    let publisher = host_of(url);
    if !fetched.host.eq_ignore_ascii_case(publisher) {
        return Err(format!(
            "it was sent from {}, not the publisher's {publisher}",
            fetched.host.chars().take(100).collect::<String>()
        ));
    }
    let mut bytes = Vec::new();
    fetched
        .body
        .take(MAX_CHECKSUMS + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() as u64 > MAX_CHECKSUMS {
        return Err("it is larger than 1 MiB".into());
    }
    Ok(bytes)
}

/// Reads the publisher's checksum for `image` now, its signature checked when it is
/// signed.
pub fn published_checksum(image: &CloudImage, fetch: &dyn Fetch) -> Result<Vec<u8>, String> {
    published_checksum_at(image, fetch, now())
}

/// [`published_checksum`] at `now` (seconds since 1970).
pub(crate) fn published_checksum_at(
    image: &CloudImage,
    fetch: &dyn Fetch,
    now: u64,
) -> Result<Vec<u8>, String> {
    let bytes = fetch_small(image.checksums, fetch)?;
    let text = match image.signature {
        Signature::None => String::from_utf8_lossy(&bytes).into_owned(),
        Signature::Detached { url, key } => {
            let signature =
                fetch_small(url, fetch).map_err(|why| format!("its signature ({url}): {why}"))?;
            openpgp_verify::verify_detached(&bytes, &signature, &pinned(key)?, now)
                .map_err(|why| format!("its signature by {} failed: {why}", key.name))?;
            String::from_utf8_lossy(&bytes).into_owned()
        }
        Signature::Clear(key) => {
            openpgp_verify::verify_cleartext(&bytes, &pinned(key)?, now)
                .map_err(|why| format!("its signature by {} failed: {why}", key.name))?
                .0
        }
    };
    find_checksum(&text, image.file_name(), image.checksum)
}

/// The pinned key, read.
fn pinned(key: &SigningKey) -> Result<Vec<openpgp_verify::PublicKey>, String> {
    openpgp_verify::read_keys(key.key.as_bytes())
        .map_err(|why| format!("the pinned key {} can't be read: {why}", key.name))
}

/// Seconds since 1970.
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

fn io_why(what: &Path, e: &io::Error) -> String {
    format!("{}: {e}", what.display())
}

/// The whole download; the state it ends in.
fn run(image: &CloudImage, folder: &Path, fetch: &dyn Fetch, download: &Download) -> State {
    if let Err(e) = fs::create_dir_all(folder) {
        return State::Failed(io_why(folder, &e));
    }
    // One writer per image, across vmcraft processes.
    let lock_path = folder.join(".lock");
    let lock_file = match OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&lock_path)
    {
        Ok(file) => file,
        Err(e) => return State::Failed(io_why(&lock_path, &e)),
    };
    match lock_file.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => {
            return State::Failed(
                "Another download of this image is still running; try again shortly.".into(),
            );
        }
        Err(TryLockError::Error(e)) => return State::Failed(io_why(&lock_path, &e)),
    }

    let path = folder.join(image_name(image));
    let record = record_path(folder, image);
    let expected = match published_checksum(image, fetch) {
        Ok(hash) => hash,
        Err(why) if path.is_file() && record.is_file() => {
            return State::Done {
                path,
                note: Some(format!(
                    "The publisher's checksums couldn't be read ({why}), so this is the image downloaded and verified before; it may not be the newest."
                )),
            };
        }
        Err(why) => {
            return State::Failed(format!(
                "The publisher's checksum file ({}) couldn't be used: {why}.",
                image.checksums
            ));
        }
    };
    if path.is_file()
        && fs::read_to_string(&record).ok().as_deref() == Some(&record_text(image, &expected))
    {
        return State::Done { path, note: None };
    }
    // A new image is coming: the old one's record goes first, so a crash never leaves a
    // record that doesn't match its image.
    let _ = fs::remove_file(&record);

    let part = folder.join(format!("{}.part", image.file_name()));
    if let Err(end) = fetch_to(image, &part, fetch, download) {
        return end;
    }
    if download.cancelled() {
        let _ = fs::remove_file(&part);
        return State::Cancelled;
    }
    download.set(State::Verifying);
    match hash_file(&part, image.checksum) {
        Ok(hash) if hash == expected => {}
        Ok(_) => {
            let _ = fs::remove_file(&part);
            return State::Failed(
                "The download doesn't match the publisher's checksum, so it was deleted. Try again; if it happens again, the mirror may be broken.".into(),
            );
        }
        Err(e) => return State::Failed(io_why(&part, &e)),
    }
    let placed = match image.compression {
        Compression::None => fs::rename(&part, &path).map_err(|e| io_why(&path, &e)),
        Compression::Xz => {
            download.set(State::Unpacking);
            let unpacked = unpack_xz(&part, &path);
            let _ = fs::remove_file(&part);
            unpacked
        }
    };
    if let Err(why) = placed {
        return State::Failed(why);
    }
    let temp = folder.join(".verified.tmp");
    let written =
        fs::write(&temp, record_text(image, &expected)).and_then(|()| fs::rename(&temp, &record));
    match written {
        Ok(()) => State::Done { path, note: None },
        Err(e) => State::Failed(io_why(&record, &e)),
    }
}

/// Downloads the image into `part`, resuming what is there. `Err` is the state to end
/// in.
fn fetch_to(
    image: &CloudImage,
    part: &Path,
    fetch: &dyn Fetch,
    download: &Download,
) -> Result<(), State> {
    // A server may refuse a range it can't serve (416): then once more from the start.
    for _ in 0..2 {
        let from = fs::metadata(part).map_or(0, |m| m.len());
        let fetched = fetch
            .get(image.url, from)
            .map_err(|why| State::Failed(format!("The download couldn't start: {why}.")))?;
        let (mut file, from) = match fetched.status {
            206 if from > 0 => (
                OpenOptions::new()
                    .append(true)
                    .open(part)
                    .map_err(|e| State::Failed(io_why(part, &e)))?,
                from,
            ),
            200 => (
                File::create(part).map_err(|e| State::Failed(io_why(part, &e)))?,
                0,
            ),
            416 if from > 0 => {
                let _ = fs::remove_file(part);
                continue;
            }
            status => {
                return Err(State::Failed(format!(
                    "The download's server answered HTTP {status}."
                )));
            }
        };
        let total = fetched.length.map(|length| length.saturating_add(from));
        if total.is_some_and(|total| total > MAX_IMAGE_BYTES) {
            let _ = fs::remove_file(part);
            return Err(State::Failed(too_large()));
        }
        let mut done = from;
        download.set(State::Downloading { done, total });
        let mut body = fetched.body;
        let mut buffer = vec![0_u8; CHUNK];
        loop {
            if download.cancelled() {
                drop(file);
                let _ = fs::remove_file(part);
                return Err(State::Cancelled);
            }
            let read = match body.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // What arrived stays, for the next try to resume from.
                Err(e) => {
                    return Err(State::Failed(format!(
                        "The download stopped ({e}); downloading again resumes it."
                    )));
                }
            };
            let chunk = buffer.get(..read).unwrap_or_default();
            done = done.saturating_add(read as u64);
            if done > MAX_IMAGE_BYTES {
                drop(file);
                let _ = fs::remove_file(part);
                return Err(State::Failed(too_large()));
            }
            file.write_all(chunk)
                .map_err(|e| State::Failed(io_why(part, &e)))?;
            download.set(State::Downloading { done, total });
        }
        file.flush().map_err(|e| State::Failed(io_why(part, &e)))?;
        if total.is_some_and(|total| done < total) {
            return Err(State::Failed(
                "The download ended early; downloading again resumes it.".into(),
            ));
        }
        return Ok(());
    }
    Err(State::Failed(
        "The download's server refused to resume it, twice.".into(),
    ))
}

fn too_large() -> String {
    format!(
        "The image is larger than {} GiB, more than any catalog image should be, so it was deleted.",
        MAX_IMAGE_BYTES >> 30
    )
}

pub(crate) fn hash_file(path: &Path, checksum: Checksum) -> io::Result<Vec<u8>> {
    fn digest<D: sha2::Digest>(mut file: File) -> io::Result<Vec<u8>> {
        let mut hasher = D::new();
        let mut buffer = vec![0_u8; CHUNK];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                return Ok(hasher.finalize().to_vec());
            }
            hasher.update(buffer.get(..read).unwrap_or_default());
        }
    }
    let file = File::open(path)?;
    match checksum {
        Checksum::Sha256 => digest::<sha2::Sha256>(file),
        Checksum::Sha512 => digest::<sha2::Sha512>(file),
    }
}

/// A writer that refuses to grow past a limit.
struct Bounded<W> {
    inner: W,
    left: u64,
}

impl<W: Write> Write for Bounded<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let len = data.len() as u64;
        if len > self.left {
            return Err(io::Error::other(format!(
                "it unpacks to more than {} GiB",
                MAX_UNPACKED_BYTES >> 30
            )));
        }
        let written = self.inner.write(data)?;
        self.left = self.left.saturating_sub(written as u64);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn unpack_xz(from: &Path, to: &Path) -> Result<(), String> {
    let temp = to.with_extension("unpacking");
    let result = (|| {
        let mut input = BufReader::new(File::open(from).map_err(|e| io_why(from, &e))?);
        let output = File::create(&temp).map_err(|e| io_why(&temp, &e))?;
        let mut output = Bounded {
            inner: io::BufWriter::new(output),
            left: MAX_UNPACKED_BYTES,
        };
        lzma_rs::xz_decompress(&mut input, &mut output)
            .map_err(|e| format!("The image couldn't be unpacked: {e}."))?;
        output.flush().map_err(|e| io_why(&temp, &e))?;
        fs::rename(&temp, to).map_err(|e| io_why(to, &e))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

#[cfg(test)]
mod tests;
