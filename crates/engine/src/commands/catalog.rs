//! Commands about the OS catalog and its downloads.

use serde_json::{Value, json};

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const OS_PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "os",
    ParamKind::Text { max_len: 64 },
    "The operating system's id, as catalog.list gives it.",
)];

pub fn commands() -> Vec<Command> {
    vec![
        Command {
            id: "catalog.list",
            label: "Operating Systems",
            description: "Lists the operating systems the New VM form offers: each with its id (vm.create's os), name, family, defaults (processors, memory, disk, firmware, TPM), sources (cloud-image: the publisher's image, downloaded and verified; iso: a live or installer ISO on this computer, for Windows the only one) and cached: its downloaded image, if there is one.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(list),
        },
        Command {
            id: "catalog.download",
            label: "Download Image",
            description: "Downloads an operating system's cloud image into the image cache, in the background: over HTTPS only, checked against the publisher's checksum, resumed when an earlier try left part of it, and reused when the cached one is still current. Returns at once with its progress; catalog.downloads follows it. A download already running is returned as it is.",
            shortcut: None,
            params: OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(download),
        },
        Command {
            id: "catalog.downloads",
            label: "Downloads",
            description: "The image downloads of this run: each with its os and state (checking, downloading with done and total bytes, verifying, unpacking, done with its path, failed with why, or cancelled).",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(downloads),
        },
        Command {
            id: "catalog.cancel-download",
            label: "Cancel Download",
            description: "Stops an operating system's image download; what was downloaded is deleted.",
            shortcut: None,
            params: OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(cancel),
        },
    ]
}

fn os(params: &Params) -> Result<&'static crate::catalog::Os, CommandError> {
    let id = params.text("os").unwrap_or_default();
    crate::catalog::find(id).ok_or_else(|| {
        CommandError::BadArguments(vec![format!(
            "os {id:?} isn't in the catalog (catalog.list lists it)"
        )])
    })
}

fn list(engine: &mut Engine, _: &Params) -> Output {
    let oses: Vec<Value> = crate::catalog::CATALOG
        .iter()
        .map(|os| {
            let mut entry = os.to_json();
            if let Some(fields) = entry.as_object_mut() {
                fields.insert(
                    "cached".into(),
                    json!(crate::download::cached(os, &engine.host.image_cache)),
                );
            }
            entry
        })
        .collect();
    Ok(json!({"oses": oses}))
}

fn download(engine: &mut Engine, params: &Params) -> Output {
    let os = os(params)?;
    let started = engine
        .downloads()
        .start(os, &engine.host.image_cache, engine.fetch())
        .map_err(CommandError::Failed)?;
    Ok(started.to_json())
}

fn downloads(engine: &mut Engine, _: &Params) -> Output {
    let all: Vec<Value> = engine
        .downloads()
        .all()
        .iter()
        .map(|d| d.to_json())
        .collect();
    Ok(json!({"downloads": all}))
}

fn cancel(engine: &mut Engine, params: &Params) -> Output {
    let os = os(params)?;
    let download = engine
        .downloads()
        .of(os.id)
        .filter(|d| !d.finished())
        .ok_or_else(|| CommandError::Failed(format!("{} isn't being downloaded.", os.name)))?;
    download.cancel();
    Ok(download.to_json())
}
