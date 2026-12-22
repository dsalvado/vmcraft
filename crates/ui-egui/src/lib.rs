//! The vmcraft interface: the main window over a backend that runs the commands.

pub mod about;
pub mod app;
pub mod backend;
pub mod closing;
pub mod commands;
pub mod compat_view;
#[cfg(target_os = "linux")]
pub mod console_input;
pub mod console_view;
pub mod copies;
pub mod device_bar;
pub mod devices;
pub mod dialogs;
pub mod editor;
pub mod frame;
pub mod guest_input;
pub mod hardware;
pub mod home;
pub mod jobs;
pub mod keys;
pub mod library;
pub mod log_view;
pub mod look;
pub mod menus;
pub mod moves;
pub mod network;
pub mod new_vm;
pub mod serial_view;
pub mod settings;
pub mod terminal;
pub mod tools;

pub use about::BuildInfo;
pub use app::Vmcraft;
pub use backend::Backend;
pub use craft;
