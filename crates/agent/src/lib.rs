//! The host agent's JSON control channel.
//!
//! The host agent is a long-running process that owns the [`engine::Engine`], so VMs
//! keep running after the command, window or browser tab that started them is gone.
//! Front ends talk to it over a Unix socket in the user's private runtime folder
//! (`$XDG_RUNTIME_DIR/vmcraft/agent.sock`): one JSON object per line each way.
//!
//! Requests: `{"id": 1, "method": "run", "command": "vm.power-on", "arguments": {...}}`.
//! Methods: `hello` (versions), `describe` (every command), `availability` and `run`
//! (one command), and `display` (`arguments: {"bundle": ...}`), whose reply comes with
//! a socket attached (`SCM_RIGHTS`): a D-Bus connection to the running VM's display, for
//! the console ([`Client::open_display`]); `vnc` (the same arguments), with a connection
//! to the VM's VNC server, the console's fallback ([`Client::open_vnc`]); and `serial`
//! (the same arguments), with a connection to the VM's serial port
//! ([`Client::open_serial`]). Replies carry the request's `id` and either
//! `result` or `error` (`{"code": "disabled", "message": "..."}`); see [`protocol`].
//!
//! The same commands are also served as a local REST API on `api.sock` beside it; see
//! [`rest`].
//!
//! Only this user can reach the socket: its folder is checked to be theirs and closed
//! to others ([`engine::host::ensure_private_dir`]). Requests are still treated as
//! hostile: size-capped, checked, and answered with an error rather than a crash.

#![cfg(unix)]

pub mod autostart;
pub mod client;
pub mod protocol;
pub mod rest;
pub mod server;
pub mod service;
pub mod usb_watch;

use std::path::{Path, PathBuf};

pub use client::{Client, ClientError};
pub use rest::api_socket_path;
pub use server::Server;

/// The agent's socket in a runtime folder such as `$XDG_RUNTIME_DIR/vmcraft`.
pub fn socket_path(runtime_root: &Path) -> PathBuf {
    runtime_root.join("agent.sock")
}

/// The lock a running agent holds, so only one serves each runtime folder.
pub fn lock_path(runtime_root: &Path) -> PathBuf {
    runtime_root.join("agent.lock")
}
