//! The agent's side: one shared engine, one thread per connection.

use std::io::{BufReader, ErrorKind, Write};
use std::os::fd::AsFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use engine::Engine;
use engine::commands::{Availability, CommandError, Registry};
use serde_json::{Map, Value, json};

use crate::protocol::{
    MAX_REQUEST, PROTOCOL, availability_to_json, code, error_to_json, read_line,
    send_line_with_file,
};
use crate::rest;

/// Which protocol a socket speaks.
#[derive(Debug, Clone, Copy)]
enum Channel {
    Json,
    Rest,
}

/// Connections served at once; more are told to try later and closed.
pub const MAX_CONNECTIONS: usize = 64;

/// A connection idle this long is closed.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// How long a REST client may take to send its request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// How long a reply may take to write before the client is given up on.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How often the accept loop checks for a stop request and reaps exited VMs.
const TICK: Duration = Duration::from_millis(50);
const REAP_EVERY: Duration = Duration::from_secs(1);

/// The agent: the command registry and the one engine every connection shares.
///
/// Commands run one at a time, under the engine's lock. That is simple and safe for M0;
/// a long command (importing a large VM) makes the others wait.
#[derive(Debug)]
pub struct Server {
    registry: Registry,
    engine: Mutex<Engine>,
    connections: AtomicUsize,
}

impl Server {
    pub fn new(engine: Engine) -> Arc<Self> {
        Arc::new(Self {
            registry: Registry::default(),
            engine: Mutex::new(engine),
            connections: AtomicUsize::new(0),
        })
    }

    /// The engine. Commands never panic, but a poisoned lock is recovered rather than
    /// taking the agent and its VMs down.
    pub fn engine(&self) -> MutexGuard<'_, Engine> {
        self.engine.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every command, as the registry describes them.
    pub fn describe(&self) -> Value {
        self.registry.describe()
    }

    /// Runs command `id` in the shared engine.
    pub fn run(&self, id: &str, arguments: &Map<String, Value>) -> Result<Value, CommandError> {
        let mut engine = self.engine();
        self.registry.run(&mut engine, id, arguments)
    }

    /// Whether command `id` can run with `arguments` now.
    pub fn availability(&self, id: &str, arguments: &Map<String, Value>) -> Availability {
        let engine = self.engine();
        self.registry.availability(&engine, id, arguments)
    }

    /// Accepts JSON-channel connections until `stop` is set, and reaps exited VMs.
    pub fn serve(self: &Arc<Self>, listener: &UnixListener, stop: &AtomicBool) {
        self.accept_loop(listener, stop, Channel::Json, true);
    }

    /// Accepts REST connections ([`crate::rest`]) until `stop` is set.
    pub fn serve_api(self: &Arc<Self>, listener: &UnixListener, stop: &AtomicBool) {
        self.accept_loop(listener, stop, Channel::Rest, false);
    }

    fn accept_loop(
        self: &Arc<Self>,
        listener: &UnixListener,
        stop: &AtomicBool,
        channel: Channel,
        reap: bool,
    ) {
        if let Err(e) = listener.set_nonblocking(true) {
            eprintln!("host agent: can't poll the socket ({e}); stopping needs a connection");
        }
        let mut last_reap = Instant::now();
        while !stop.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => self.accept(stream, channel),
                // WouldBlock: nothing waiting. Anything else (out of file handles, a
                // client gone before accept) is passing; keep serving.
                Err(_) => std::thread::sleep(TICK),
            }
            if reap && last_reap.elapsed() >= REAP_EVERY {
                last_reap = Instant::now();
                // Never wait for a busy engine here: that would stall accepting.
                if let Ok(mut engine) = self.engine.try_lock() {
                    engine.reap_exited();
                }
            }
        }
    }

    fn accept(self: &Arc<Self>, mut stream: UnixStream, channel: Channel) {
        if self.connections.fetch_add(1, Ordering::SeqCst) >= MAX_CONNECTIONS {
            self.connections.fetch_sub(1, Ordering::SeqCst);
            let _ = stream.set_nonblocking(false);
            let _ = stream.set_write_timeout(Some(WRITE_TIMEOUT));
            let _ = match channel {
                Channel::Json => send(
                    &mut stream,
                    &bad_request(Value::Null, "too many connections; try again later"),
                ),
                Channel::Rest => rest::write_response(&mut stream, &rest::busy()),
            };
            return;
        }
        let server = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("agent-connection".into())
            .spawn(move || {
                match channel {
                    Channel::Json => server.connection(stream),
                    Channel::Rest => server.rest_connection(stream),
                }
                server.connections.fetch_sub(1, Ordering::SeqCst);
            });
        if spawned.is_err() {
            self.connections.fetch_sub(1, Ordering::SeqCst);
        }
    }

    fn connection(&self, stream: UnixStream) {
        // Accepted sockets may inherit the listener's non-blocking mode.
        if stream.set_nonblocking(false).is_err()
            || stream.set_read_timeout(Some(IDLE_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err()
        {
            return;
        }
        let Ok(reader) = stream.try_clone() else {
            return;
        };
        let mut reader = BufReader::new(reader);
        let mut writer = stream;
        loop {
            let (reply, file) = match read_line(&mut reader, MAX_REQUEST) {
                Ok(Some(line)) => self.answer_line(&line),
                Ok(None) => return,
                Err(e) if e.kind() == ErrorKind::InvalidData => {
                    let _ = send(
                        &mut writer,
                        &bad_request(Value::Null, "the request is too long"),
                    );
                    return;
                }
                // Idle timeout, or the client went away.
                Err(_) => return,
            };
            let sent = match file {
                Some(file) => serde_json::to_vec(&reply)
                    .map_err(std::io::Error::other)
                    .and_then(|mut line| {
                        line.push(b'\n');
                        send_line_with_file(&mut writer, &line, file.as_fd())
                    }),
                None => send(&mut writer, &reply),
            };
            if sent.is_err() {
                return;
            }
        }
    }

    /// Serves one REST request, then closes.
    fn rest_connection(&self, mut stream: UnixStream) {
        if stream.set_nonblocking(false).is_err()
            || stream.set_read_timeout(Some(REQUEST_TIMEOUT)).is_err()
            || stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err()
        {
            return;
        }
        let response = match rest::read_request(&mut stream) {
            Ok(request) => self.answer(&request),
            Err(rest::ReadError::Refuse(response)) => response,
            Err(rest::ReadError::Gone) => return,
        };
        let _ = rest::write_response(&mut stream, &response);
    }

    /// Answers one request line, with a socket attached for `display` (the console's
    /// D-Bus connection), `vnc` (its VNC server) and `serial` (the serial port).
    fn answer_line(&self, line: &[u8]) -> (Value, Option<UnixStream>) {
        let request = serde_json::from_slice::<Value>(line).unwrap_or(Value::Null);
        let method = match request.get("method").and_then(Value::as_str) {
            Some(method @ ("display" | "serial" | "vnc")) => method,
            _ => return (self.handle(line), None),
        };
        let id = match request.get("id") {
            Some(id @ Value::Number(_)) => id.clone(),
            _ => Value::Null,
        };
        let Some(bundle) = request
            .get("arguments")
            .and_then(|a| a.get("bundle"))
            .and_then(Value::as_str)
        else {
            return (
                bad_request(id, &format!("{method} needs the VM's bundle")),
                None,
            );
        };
        let bundle = std::path::Path::new(bundle);
        let opened = if method == "serial" {
            self.engine()
                .open_serial(bundle)
                .map(|stream| (json!({"serial": "com1"}), stream))
        } else if method == "vnc" {
            self.engine()
                .open_vnc(bundle)
                .map(|stream| (json!({"display": "vnc"}), stream))
        } else {
            self.engine()
                .open_display(bundle)
                .map(|stream| (json!({"display": "dbus"}), stream))
        };
        match opened {
            Ok((answer, stream)) => (reply(id, Ok(answer)), Some(stream)),
            Err(e) => (
                reply(id, Err(error_to_json(&CommandError::Failed(e.to_string())))),
                None,
            ),
        }
    }

    /// Answers one request line (every method but `display`).
    pub fn handle(&self, line: &[u8]) -> Value {
        let Ok(request) = serde_json::from_slice::<Value>(line) else {
            return bad_request(Value::Null, "the request is not JSON");
        };
        let Some(request) = request.as_object() else {
            return bad_request(Value::Null, "the request must be a JSON object");
        };
        let id = match request.get("id") {
            None => Value::Null,
            Some(id @ Value::Number(_)) => id.clone(),
            Some(Value::String(text)) if text.len() <= 100 => Value::String(text.clone()),
            Some(_) => return bad_request(Value::Null, "id must be a number or short text"),
        };
        if let Some(name) = request
            .keys()
            .find(|k| !matches!(k.as_str(), "id" | "method" | "command" | "arguments"))
        {
            let name: String = name.chars().take(64).collect();
            return bad_request(id, &format!("unknown field {name:?}"));
        }
        let empty = Map::new();
        let arguments = match request.get("arguments") {
            None => &empty,
            Some(Value::Object(arguments)) => arguments,
            Some(_) => return bad_request(id, "arguments must be an object"),
        };
        let command = request.get("command").and_then(Value::as_str);
        match (request.get("method").and_then(Value::as_str), command) {
            (Some("hello"), _) => reply(
                id,
                Ok(json!({
                    "agent": vm_core::branding::DISPLAY_NAME,
                    "version": env!("CARGO_PKG_VERSION"),
                    "protocol": PROTOCOL,
                })),
            ),
            (Some("describe"), _) => reply(id, Ok(self.describe())),
            (Some("availability"), Some(command)) => {
                let availability = self.availability(command, arguments);
                reply(id, Ok(availability_to_json(&availability)))
            }
            (Some("run"), Some(command)) => {
                let result = self.run(command, arguments);
                reply(id, result.map_err(|e| error_to_json(&e)))
            }
            (Some("availability" | "run"), None) => bad_request(id, "command is required"),
            _ => bad_request(
                id,
                "method must be hello, describe, availability, run, display, vnc or serial",
            ),
        }
    }
}

fn reply(id: Value, result: Result<Value, Value>) -> Value {
    match result {
        Ok(result) => json!({"id": id, "result": result}),
        Err(error) => json!({"id": id, "error": error}),
    }
}

fn bad_request(id: Value, message: &str) -> Value {
    reply(
        id,
        Err(json!({"code": code::BAD_REQUEST, "message": message})),
    )
}

fn send(stream: &mut UnixStream, value: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    line.push(b'\n');
    stream.write_all(&line)?;
    stream.flush()
}
