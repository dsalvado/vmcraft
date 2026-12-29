//! `vmcraft`, the desktop app: the main window over the host agent, or over an engine in this
//! process when no agent runs.
//!
//! Set `VMCRAFT_PREVIEW=1` in a development build to see the items planned for later releases
//! (disabled) and a sample VM in the library. Release builds ignore it.

mod backend;

use std::process::ExitCode;

use craft::behavior::placement::Defaults;
use craft::ui::runtime::frame::{FrameInput, FrameOutput};
use craft::ui::shell::app::{AppSpec, ShellApp, run};
use craft::ui::shell::embed::CloseDecision;
use egui::Ui;
use ui_egui::{BuildInfo, Vmcraft};

const WINDOW: [f32; 2] = [1200.0, 760.0];
const WINDOW_MIN: [f32; 2] = [720.0, 480.0];

/// The window as the craft driver runs it.
struct Desktop(Vmcraft);

impl ShellApp for Desktop {
    fn frame_input(&mut self) -> FrameInput {
        self.0.frame_input()
    }

    fn ui(&mut self, ui: &mut Ui) {
        self.0.ui(ui);
    }

    fn close_requested(&mut self) -> CloseDecision {
        if self.0.close_requested() {
            CloseDecision::Close
        } else {
            CloseDecision::Hold
        }
    }

    fn output(&mut self, output: FrameOutput) {
        self.0.output(output);
    }
}

/// What the build script recorded about this build.
const BUILD: BuildInfo = BuildInfo {
    version: env!("CARGO_PKG_VERSION"),
    commit: env!("VMCRAFT_COMMIT"),
    time: env!("VMCRAFT_BUILD_TIME"),
    profile: env!("VMCRAFT_PROFILE"),
    target: env!("VMCRAFT_TARGET"),
    rustc: env!("VMCRAFT_RUSTC"),
};

/// Whether to show the preview: development builds only, when `VMCRAFT_PREVIEW` is `1`.
fn preview() -> bool {
    cfg!(debug_assertions) && std::env::var_os("VMCRAFT_PREVIEW").is_some_and(|value| value == "1")
}

fn main() -> ExitCode {
    if std::env::args()
        .skip(1)
        .any(|arg| arg == "--version" || arg == "-V")
    {
        println!("{}\n{}", BUILD.short(), BUILD.report());
        return ExitCode::SUCCESS;
    }
    let _log = logging::start(
        logging::Program {
            name: env!("CARGO_BIN_NAME"),
            version: env!("CARGO_PKG_VERSION"),
            stderr: false,
        },
        logging::folder().as_deref(),
    );
    log::info!("build: {}", BUILD.report().replace('\n', ", "));
    let spec = AppSpec::new(
        vm_core::branding::APP_ID,
        vm_core::branding::DISPLAY_NAME,
        Defaults::new(WINDOW, WINDOW_MIN),
    )
    .icon(include_bytes!("../../../assets/app-icon/icon-256.png"));
    let preview = preview();
    match run(spec, move |ctx| {
        Desktop(
            Vmcraft::new(backend::connect(), BUILD, preview)
                .with_picker(Box::new(backend::NativePicker::new(ctx)))
                .with_host_clipboard(Box::new(backend::SystemClipboard::default()))
                .with_window_opener(Box::new(backend::open_window))
                .with_first_run()
                .with_kept_tabs(),
        )
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            log::error!("the window couldn't run: {error}");
            eprintln!("{}", BUILD.short());
            eprintln!("{}: {error}", vm_core::branding::DISPLAY_NAME);
            ExitCode::FAILURE
        }
    }
}
