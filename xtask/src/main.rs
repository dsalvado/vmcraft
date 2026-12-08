//! Project tasks, run with `cargo xtask <task>`.
//!
//! - `ci`: the quality gate to pass before every commit: formatting, clippy with
//!   warnings as errors, tests, the asset check, the layering check, cargo-deny (licences
//!   and advisories) and the wasm build.
//! - `layers`: checks that workspace crates only depend downwards.
//! - `assets`: checks that every file under `assets/` is credited in `ATTRIBUTION.md`.

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use serde_json::Value;

const USAGE: &str = "usage: cargo xtask <ci | layers | assets>";
const WASM_TARGET: &str = "wasm32-unknown-unknown";

fn main() -> ExitCode {
    let task = std::env::args().nth(1);
    let result = match task.as_deref() {
        Some("ci") => ci(),
        Some("layers") => layers(),
        Some("assets") => assets(),
        _ => Err(USAGE.to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("error: {message}");
            ExitCode::FAILURE
        }
    }
}

fn ci() -> Result<(), String> {
    step("Formatting", || cargo(&["fmt", "--all", "--check"]))?;
    step("Clippy", || {
        cargo(&[
            "clippy",
            "--workspace",
            "--all-targets",
            "--locked",
            "--",
            "-D",
            "warnings",
        ])
    })?;
    step("Tests", || cargo(&["test", "--workspace", "--locked"]))?;
    step("Assets", assets)?;
    step("Layers", layers)?;
    step("Licences and advisories (cargo-deny)", deny)?;
    step("Wasm build", wasm)?;
    println!("\n==> All checks passed");
    Ok(())
}

fn step(name: &str, run: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    println!("\n==> {name}");
    run().map_err(|e| format!("{name} failed: {e}"))
}

fn cargo(args: &[&str]) -> Result<(), String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    run(Command::new(cargo).args(args).current_dir(root()?))
}

fn run(command: &mut Command) -> Result<(), String> {
    let status = command
        .status()
        .map_err(|e| format!("could not start {:?}: {e}", command.get_program()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{:?} exited with {status}", command.get_program()))
    }
}

fn root() -> Result<PathBuf, String> {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| "xtask is not inside the workspace".to_owned())
}

fn deny() -> Result<(), String> {
    let installed = Command::new("cargo-deny")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if !installed {
        return Err("cargo-deny is not installed: cargo install --locked cargo-deny".into());
    }
    cargo(&["deny", "--locked", "check"])
}

/// Builds every crate marked `wasm = true` for the browser target, so code shared with
/// the web build never picks up something that only works natively.
fn wasm() -> Result<(), String> {
    let packages = workspace_packages()?;
    let mut args = vec!["build", "--locked", "--target", WASM_TARGET];
    let names: Vec<&str> = packages
        .iter()
        .filter(|p| p.wasm)
        .map(|p| p.name.as_str())
        .collect();
    if names.is_empty() {
        println!("no crates are marked wasm = true");
        return Ok(());
    }
    for name in &names {
        args.extend(["--package", name]);
    }
    cargo(&args)
}

// ---------------------------------------------------------------------------------
// Layers

/// A crate's place in the workspace. A crate may depend only on crates in its own
/// layer or a lower one; nothing may depend on a tool.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Layer {
    Low,
    Engine,
    Ui,
    App,
    Tool,
}

impl Layer {
    fn parse(text: &str) -> Option<Self> {
        match text {
            "low" => Some(Self::Low),
            "engine" => Some(Self::Engine),
            "ui" => Some(Self::Ui),
            "app" => Some(Self::App),
            "tool" => Some(Self::Tool),
            _ => None,
        }
    }
}

#[derive(Debug)]
struct Package {
    name: String,
    layer: Option<Layer>,
    wasm: bool,
    dependencies: Vec<String>,
}

fn workspace_packages() -> Result<Vec<Package>, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let output = Command::new(cargo)
        .args(["metadata", "--format-version", "1", "--no-deps", "--locked"])
        .current_dir(root()?)
        .output()
        .map_err(|e| format!("could not run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("cargo metadata gave unreadable JSON: {e}"))?;
    let packages = metadata
        .get("packages")
        .and_then(Value::as_array)
        .ok_or("cargo metadata has no package list")?;
    Ok(packages
        .iter()
        .map(|p| Package {
            name: p
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            layer: p
                .pointer("/metadata/layer")
                .and_then(Value::as_str)
                .and_then(Layer::parse),
            wasm: p
                .pointer("/metadata/wasm")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            dependencies: p
                .get("dependencies")
                .and_then(Value::as_array)
                .map(|deps| {
                    deps.iter()
                        .filter_map(|d| d.get("name").and_then(Value::as_str).map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default(),
        })
        .collect())
}

fn layers() -> Result<(), String> {
    let problems = layer_problems(&workspace_packages()?);
    if problems.is_empty() {
        println!("layering is clean");
        Ok(())
    } else {
        for problem in &problems {
            eprintln!("  {problem}");
        }
        Err(format!("{} layering problem(s)", problems.len()))
    }
}

fn is_egui(name: &str) -> bool {
    name.starts_with("egui") || matches!(name, "eframe" | "epaint" | "emath" | "ecolor")
}

fn layer_problems(packages: &[Package]) -> Vec<String> {
    let mut problems = Vec::new();
    for package in packages {
        let Some(layer) = package.layer else {
            problems.push(format!(
                "{}: set [package.metadata] layer = \"low\" | \"engine\" | \"ui\" | \"app\" | \"tool\"",
                package.name
            ));
            continue;
        };
        for dependency in &package.dependencies {
            if layer < Layer::Ui && is_egui(dependency) {
                problems.push(format!(
                    "{}: depends on {dependency}, but nothing below the UI layer may use egui",
                    package.name
                ));
            }
            let Some(target) = packages.iter().find(|p| &p.name == dependency) else {
                continue;
            };
            match target.layer {
                Some(Layer::Tool) => problems.push(format!(
                    "{}: depends on the tool crate {dependency}",
                    package.name
                )),
                Some(target_layer) if target_layer > layer && layer != Layer::Tool => {
                    problems.push(format!(
                        "{} ({layer:?}) depends on {dependency} ({target_layer:?}), a higher layer",
                        package.name
                    ));
                }
                _ => {}
            }
        }
    }
    problems
}

// ---------------------------------------------------------------------------------
// Assets

/// Every file under `assets/` must be named in `ATTRIBUTION.md`, with its source and
/// licence.
fn assets() -> Result<(), String> {
    let root = root()?;
    let attribution = std::fs::read_to_string(root.join("ATTRIBUTION.md"))
        .map_err(|e| format!("could not read ATTRIBUTION.md: {e}"))?;
    let mut files = Vec::new();
    collect_files(&root.join("assets"), &mut files)?;
    let missing: Vec<String> = files
        .iter()
        .filter_map(|f| f.strip_prefix(&root).ok())
        .map(|f| f.to_string_lossy().replace('\\', "/"))
        .filter(|f| !attribution.contains(f.as_str()))
        .collect();
    if missing.is_empty() {
        println!("{} asset(s), all credited", files.len());
        Ok(())
    } else {
        for file in &missing {
            eprintln!("  {file} is not listed in ATTRIBUTION.md");
        }
        Err(format!("{} asset(s) without attribution", missing.len()))
    }
}

fn collect_files(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), String> {
    if !dir.exists() {
        return Ok(());
    }
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("could not read {}: {e}", dir.display()))?;
    for entry in entries {
        let path = entry
            .map_err(|e| format!("could not read {}: {e}", dir.display()))?
            .path();
        if path.is_dir() {
            collect_files(&path, files)?;
        } else {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(name: &str, layer: Option<Layer>, dependencies: &[&str]) -> Package {
        Package {
            name: name.into(),
            layer,
            wasm: false,
            dependencies: dependencies.iter().map(|d| (*d).to_owned()).collect(),
        }
    }

    #[test]
    fn downward_and_same_layer_dependencies_are_fine() {
        let packages = [
            package("core", Some(Layer::Low), &["serde"]),
            package("qmp", Some(Layer::Low), &["core"]),
            package("engine", Some(Layer::Engine), &["core", "qmp"]),
            package("ui", Some(Layer::Ui), &["engine", "egui"]),
            package("desktop", Some(Layer::App), &["ui", "eframe"]),
            package("xtask", Some(Layer::Tool), &["engine"]),
        ];
        assert_eq!(layer_problems(&packages), Vec::<String>::new());
    }

    #[test]
    fn upward_dependencies_are_refused() {
        let packages = [
            package("core", Some(Layer::Low), &["engine"]),
            package("engine", Some(Layer::Engine), &[]),
        ];
        assert_eq!(layer_problems(&packages).len(), 1);
    }

    #[test]
    fn egui_below_the_ui_layer_is_refused() {
        let packages = [package("engine", Some(Layer::Engine), &["egui_extras"])];
        assert_eq!(layer_problems(&packages).len(), 1);
    }

    #[test]
    fn crates_must_declare_a_layer_and_never_use_tools() {
        let packages = [
            package("mystery", None, &[]),
            package("app", Some(Layer::App), &["xtask"]),
            package("xtask", Some(Layer::Tool), &[]),
        ];
        assert_eq!(layer_problems(&packages).len(), 2);
    }
}
