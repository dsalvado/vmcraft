//! The local REST API: the same commands as the JSON channel, as HTTP/1.1 on a second
//! Unix socket (`api.sock`, beside `agent.sock`), so scripts and tools can use `curl
//! --unix-socket`.
//!
//! | Request | Answer |
//! | --- | --- |
//! | `GET /v1` | `{"agent", "version", "protocol"}` |
//! | `GET /v1/commands` | every command, as `describe` gives them |
//! | `GET /v1/commands/{id}` | one command |
//! | `POST /v1/commands/{id}` | runs it; the body is a JSON object of arguments (or empty) and the answer is its result |
//! | `POST /v1/commands/{id}/availability` | whether it can run with those arguments now |
//!
//! Errors are `{"error": {"code", "message", ...}}` with the JSON channel's codes and an
//! HTTP status to match: `unknown` 404, `not-implemented` 501, `disabled` 409,
//! `bad-arguments` and `bad-request` 400, `failed` 500. Unknown paths get 404 `not-found`,
//! a wrong method 405 with `Allow`.
//!
//! It listens only on the Unix socket, which only this user can reach, like the JSON
//! channel. A TCP listener for the web build comes later, with TLS and API tokens; there is
//! none now. Requests are still treated as hostile: the head and body are size-capped,
//! bodies must be JSON with a `Content-Length`, and every connection serves one request.

use std::io::{self, Read, Write};

use engine::commands::CommandError;
use serde_json::{Map, Value, json};

use crate::protocol::{MAX_REQUEST, PROTOCOL, availability_to_json, code, error_to_json};
use crate::server::Server;

/// The REST socket in a runtime folder such as `$XDG_RUNTIME_DIR/vmcraft`.
pub fn api_socket_path(runtime_root: &std::path::Path) -> std::path::PathBuf {
    runtime_root.join("api.sock")
}

/// The longest request head (request line and headers) read.
pub const MAX_HEAD: usize = 16 << 10;

/// The most headers a request may have.
const MAX_HEADERS: usize = 32;

/// The path prefix of this version of the API.
const PREFIX: &str = "/v1";

/// A request, read and checked.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub method: String,
    /// Without the query string.
    pub path: String,
    pub body: Vec<u8>,
    /// The body's `Content-Type` is JSON.
    pub json: bool,
}

/// An answer: status and JSON body.
#[derive(Debug, PartialEq)]
pub struct Response {
    pub status: u16,
    pub body: Value,
    /// The methods a path allows, for 405.
    pub allow: Option<&'static str>,
}

impl Response {
    fn ok(body: Value) -> Self {
        Self {
            status: 200,
            body,
            allow: None,
        }
    }

    fn error(status: u16, code: &str, message: &str) -> Self {
        Self {
            status,
            body: json!({"error": {"code": code, "message": message}}),
            allow: None,
        }
    }

    fn not_allowed(allow: &'static str) -> Self {
        Self {
            allow: Some(allow),
            ..Self::error(
                405,
                "method-not-allowed",
                "this path does not take that method",
            )
        }
    }

    fn command_error(error: &CommandError) -> Self {
        let status = match error {
            CommandError::Unknown(_) => 404,
            CommandError::NotImplemented { .. } => 501,
            CommandError::Disabled(_) => 409,
            CommandError::BadArguments(_) => 400,
            CommandError::Failed(_) => 500,
        };
        Self {
            status,
            body: json!({"error": error_to_json(error)}),
            allow: None,
        }
    }
}

/// Why a request couldn't be read: the answer to send before closing, if any.
#[derive(Debug)]
pub enum ReadError {
    /// The client went away or timed out; nothing to answer.
    Gone,
    /// Answer this and close.
    Refuse(Response),
}

impl From<io::Error> for ReadError {
    fn from(_: io::Error) -> Self {
        ReadError::Gone
    }
}

fn refuse(status: u16, message: &str) -> ReadError {
    ReadError::Refuse(Response::error(status, code::BAD_REQUEST, message))
}

/// Reads one request from `stream`. A client that sends `Expect: 100-continue` is told
/// to go on before its body is read.
pub fn read_request(stream: &mut (impl Read + Write)) -> Result<Request, ReadError> {
    let mut buffer = Vec::with_capacity(1024);
    let mut chunk = [0_u8; 4096];
    let (head_len, method, path, length, json, expect) = loop {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(ReadError::Gone);
        }
        buffer.extend_from_slice(chunk.get(..read).unwrap_or_default());
        let mut headers = [httparse::EMPTY_HEADER; MAX_HEADERS];
        let mut request = httparse::Request::new(&mut headers);
        match request.parse(&buffer) {
            Ok(httparse::Status::Complete(head_len)) => {
                let method = request.method.unwrap_or_default().to_owned();
                let path = request.path.unwrap_or_default();
                let path = path
                    .split_once('?')
                    .map_or(path, |(path, _)| path)
                    .to_owned();
                let header = |name: &str| {
                    request
                        .headers
                        .iter()
                        .find(|h| h.name.eq_ignore_ascii_case(name))
                        .map(|h| String::from_utf8_lossy(h.value).trim().to_owned())
                };
                if header("transfer-encoding").is_some() {
                    return Err(refuse(
                        501,
                        "chunked bodies are not supported; send Content-Length",
                    ));
                }
                let length = match header("content-length") {
                    None => 0,
                    Some(text) => text
                        .parse::<usize>()
                        .map_err(|_| refuse(400, "Content-Length is not a number"))?,
                };
                if length > MAX_REQUEST {
                    return Err(refuse(413, "the body is too large"));
                }
                let json = header("content-type").is_some_and(|t| {
                    t.split(';')
                        .next()
                        .is_some_and(|media| media.trim().eq_ignore_ascii_case("application/json"))
                });
                let expect =
                    header("expect").is_some_and(|e| e.eq_ignore_ascii_case("100-continue"));
                break (head_len, method, path, length, json, expect);
            }
            Ok(httparse::Status::Partial) if buffer.len() < MAX_HEAD => {}
            Ok(httparse::Status::Partial) => {
                return Err(refuse(431, "the request head is too large"));
            }
            Err(_) => return Err(refuse(400, "the request is not HTTP/1.1")),
        }
    };
    let mut body = buffer.split_off(head_len.min(buffer.len()));
    if body.len() < length && expect {
        stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    while body.len() < length {
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            return Err(ReadError::Gone);
        }
        body.extend_from_slice(chunk.get(..read).unwrap_or_default());
    }
    body.truncate(length);
    Ok(Request {
        method,
        path,
        body,
        json,
    })
}

/// Writes `response` and asks the client to close.
pub fn write_response(stream: &mut impl Write, response: &Response) -> io::Result<()> {
    let mut body = serde_json::to_vec(&response.body).map_err(io::Error::other)?;
    body.push(b'\n');
    let mut head = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\n",
        response.status,
        reason(response.status),
        body.len()
    );
    if let Some(allow) = response.allow {
        head.push_str(&format!("Allow: {allow}\r\n"));
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&body)?;
    stream.flush()
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Content Too Large",
        415 => "Unsupported Media Type",
        431 => "Request Header Fields Too Large",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        503 => "Service Unavailable",
        _ => "",
    }
}

/// The answer the server's busy limit gives.
pub fn busy() -> Response {
    Response::error(
        503,
        code::BAD_REQUEST,
        "too many connections; try again later",
    )
}

impl Server {
    /// Answers one REST request.
    pub fn answer(&self, request: &Request) -> Response {
        let Some(rest) = request.path.strip_prefix(PREFIX) else {
            return not_found();
        };
        let parts: Vec<&str> = rest.split('/').filter(|part| !part.is_empty()).collect();
        let get = request.method == "GET";
        let post = request.method == "POST";
        match parts.as_slice() {
            [] if get => Response::ok(json!({
                "agent": vm_core::branding::DISPLAY_NAME,
                "version": env!("CARGO_PKG_VERSION"),
                "protocol": PROTOCOL,
            })),
            [] => Response::not_allowed("GET"),
            ["commands"] if get => Response::ok(self.describe()),
            ["commands"] => Response::not_allowed("GET"),
            ["commands", id] if get => {
                let described = self.describe();
                match described
                    .as_array()
                    .into_iter()
                    .flatten()
                    .find(|c| c.get("id").and_then(Value::as_str) == Some(id))
                {
                    Some(command) => Response::ok(command.clone()),
                    None => Response::command_error(&CommandError::Unknown(
                        id.chars().take(100).collect(),
                    )),
                }
            }
            ["commands", id] if post => match arguments(request) {
                Ok(arguments) => match self.run(id, &arguments) {
                    Ok(result) => Response::ok(result),
                    Err(error) => Response::command_error(&error),
                },
                Err(response) => response,
            },
            ["commands", _] => Response::not_allowed("GET, POST"),
            ["commands", id, "availability"] if post => match arguments(request) {
                Ok(arguments) => {
                    Response::ok(availability_to_json(&self.availability(id, &arguments)))
                }
                Err(response) => response,
            },
            ["commands", _, "availability"] => Response::not_allowed("POST"),
            _ => not_found(),
        }
    }
}

fn not_found() -> Response {
    Response::error(404, "not-found", "no such path; the API is under /v1")
}

/// The request's arguments: an empty body is none, else a JSON object.
fn arguments(request: &Request) -> Result<Map<String, Value>, Response> {
    if request.body.iter().all(u8::is_ascii_whitespace) {
        return Ok(Map::new());
    }
    if !request.json {
        return Err(Response::error(
            415,
            code::BAD_REQUEST,
            "send the arguments as Content-Type: application/json",
        ));
    }
    match serde_json::from_slice::<Value>(&request.body) {
        Ok(Value::Object(arguments)) => Ok(arguments),
        Ok(_) => Err(Response::error(
            400,
            code::BAD_REQUEST,
            "the arguments must be a JSON object",
        )),
        Err(_) => Err(Response::error(
            400,
            code::BAD_REQUEST,
            "the body is not JSON",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// A stream that reads `input` and records what is written.
    struct Duplex {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }

    impl Read for Duplex {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.input.read(buf)
        }
    }

    impl Write for Duplex {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn read(input: &[u8]) -> (Result<Request, ReadError>, Vec<u8>) {
        let mut stream = Duplex {
            input: Cursor::new(input.to_vec()),
            output: Vec::new(),
        };
        let result = read_request(&mut stream);
        (result, stream.output)
    }

    fn refused(input: &[u8]) -> u16 {
        match read(input).0 {
            Err(ReadError::Refuse(response)) => response.status,
            other => panic!("not refused: {other:?}"),
        }
    }

    #[test]
    fn a_request_is_read_with_its_body() {
        let (request, written) =
            read(b"POST /v1/commands/vm.info?x=1 HTTP/1.1\r\nContent-Type: application/json; charset=utf-8\r\nContent-Length: 2\r\n\r\n{}extra");
        let request = request.unwrap();
        assert_eq!(request.method, "POST");
        assert_eq!(request.path, "/v1/commands/vm.info");
        assert_eq!(request.body, b"{}");
        assert!(request.json);
        assert!(written.is_empty());
    }

    #[test]
    fn expect_continue_is_answered() {
        let (request, written) =
            read(b"POST /v1 HTTP/1.1\r\nContent-Length: 2\r\nExpect: 100-continue\r\n\r\n");
        assert!(
            matches!(request, Err(ReadError::Gone)),
            "the body never came"
        );
        assert_eq!(written, b"HTTP/1.1 100 Continue\r\n\r\n");
    }

    #[test]
    fn hostile_heads_are_refused() {
        assert_eq!(refused(b"GARBAGE\0\0\r\n\r\n"), 400);
        assert_eq!(
            refused(b"POST /v1 HTTP/1.1\r\nContent-Length: lots\r\n\r\n"),
            400
        );
        assert_eq!(
            refused(
                format!(
                    "POST /v1 HTTP/1.1\r\nContent-Length: {}\r\n\r\n",
                    MAX_REQUEST + 1
                )
                .as_bytes()
            ),
            413
        );
        assert_eq!(
            refused(b"POST /v1 HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n"),
            501
        );
        let long = format!("GET /v1 HTTP/1.1\r\nX-Long: {}\r\n", "a".repeat(MAX_HEAD));
        assert_eq!(refused(long.as_bytes()), 431);
        let many: String = (0..=MAX_HEADERS).map(|n| format!("X-{n}: 1\r\n")).collect();
        assert_eq!(
            refused(format!("GET /v1 HTTP/1.1\r\n{many}\r\n").as_bytes()),
            400
        );
        assert!(matches!(read(b"").0, Err(ReadError::Gone)));
    }

    #[test]
    fn responses_carry_length_and_close() {
        let mut out = Vec::new();
        write_response(&mut out, &Response::not_allowed("GET")).unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.starts_with("HTTP/1.1 405 Method Not Allowed\r\n"));
        assert!(text.contains("\r\nAllow: GET\r\n"));
        assert!(text.contains("\r\nConnection: close\r\n"));
        let body = text.split("\r\n\r\n").nth(1).unwrap();
        assert!(text.contains(&format!("Content-Length: {}\r\n", body.len())));
    }

    #[test]
    fn bodies_must_be_json_objects() {
        let request = |body: &[u8], json| Request {
            method: "POST".into(),
            path: "/v1/commands/x".into(),
            body: body.to_vec(),
            json,
        };
        assert_eq!(arguments(&request(b"", false)).unwrap(), Map::new());
        assert_eq!(
            arguments(&request(b"{\"a\":1}", false)).unwrap_err().status,
            415
        );
        assert_eq!(arguments(&request(b"[1]", true)).unwrap_err().status, 400);
        assert_eq!(arguments(&request(b"{nope", true)).unwrap_err().status, 400);
        assert_eq!(arguments(&request(b"{\"a\":1}", true)).unwrap().len(), 1);
    }
}
