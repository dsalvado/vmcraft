//! Commands about the OS catalog and its downloads.

use serde_json::{Value, json};

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const OS_PARAMS: &[ParamSpec] = &[ParamSpec::required(
    "os",
    ParamKind::Text { max_len: 64 },
    "The operating system's id, as catalog.list gives it.",
)];

const FOLDER_OS_PARAMS: &[ParamSpec] = &[
    ParamSpec::required(
        "os",
        ParamKind::Text { max_len: 64 },
        "The operating system's id, as catalog.list gives it.",
    ),
    ParamSpec::required("folder", ParamKind::Path, "The backup folder, absolute."),
];

const CACHE_PARAMS: &[ParamSpec] = &[
    ParamSpec::optional(
        "folder",
        ParamKind::Path,
        "The folder to keep downloaded images in, absolute; made when missing. Leave it out to go back to the default (in ~/.cache).",
    ),
    ParamSpec::with_default(
        "move",
        ParamKind::Bool,
        "true",
        "Move the images already downloaded there too.",
    ),
];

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
        Command {
            id: "catalog.images",
            label: "Downloaded Images",
            description: "The downloaded OS images: the folder they are kept in (and whether the user chose it), and each image's os, path and size in bytes, with the total. VMs never use these directly (creating one copies the image), so moving or deleting them leaves every VM as it is.",
            shortcut: None,
            params: &[],
            enabled: always,
            implementation: Implementation::Ready(images),
        },
        Command {
            id: "catalog.set-image-cache",
            label: "Image Folder",
            description: "Chooses the folder downloaded OS images are kept in, such as one on a larger or external disk, and by default moves those already downloaded there (across disks: copied, checked, then deleted). A chosen folder that later goes missing (a drive not connected) stops downloads with a message instead of filling the home folder.",
            shortcut: None,
            params: CACHE_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(set_image_cache),
        },
        Command {
            id: "catalog.archive-image",
            label: "Move Image to Backup",
            description: "Moves an OS's downloaded image, with its verification record, into a backup folder, freeing its space here (across disks: copied, checked, then deleted).",
            shortcut: None,
            params: FOLDER_OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(archive),
        },
        Command {
            id: "catalog.restore-image",
            label: "Bring Image Back",
            description: "Moves an OS's image back from a backup folder into the image folder, after checking it still matches the checksum it was downloaded with.",
            shortcut: None,
            params: FOLDER_OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(restore),
        },
        Command {
            id: "catalog.remove-image",
            label: "Delete Image",
            description: "Deletes an OS's downloaded image, freeing its space; it downloads again when next needed.",
            shortcut: None,
            params: OS_PARAMS,
            enabled: always,
            implementation: Implementation::Ready(remove),
        },
    ]
}

/// Refuses while `os`'s image is being downloaded.
fn not_downloading(engine: &Engine, os: &crate::catalog::Os) -> Result<(), CommandError> {
    if engine.downloads().of(os.id).is_some_and(|d| !d.finished()) {
        return Err(CommandError::Failed(format!(
            "{}'s image is being downloaded; wait for it, or cancel it, first.",
            os.name
        )));
    }
    Ok(())
}

/// A folder argument, which must be absolute.
fn folder(params: &Params) -> Result<Option<std::path::PathBuf>, CommandError> {
    match params.path("folder") {
        Some(folder) if !folder.is_absolute() => Err(CommandError::BadArguments(vec![
            "folder must be absolute".into(),
        ])),
        folder => Ok(folder),
    }
}

fn images(engine: &mut Engine, _: &Params) -> Output {
    let cache = &engine.host.image_cache;
    let images = crate::image_cache::list(cache);
    let total: u64 = images.iter().map(|image| image.bytes).sum();
    Ok(json!({
        "folder": cache,
        "chosen": engine.host.image_cache_chosen,
        "available": cache.is_dir() || !engine.host.image_cache_chosen,
        "images": images.iter().map(|image| json!({
            "os": image.os.id,
            "name": image.os.name,
            "path": image.path,
            "bytes": image.bytes,
        })).collect::<Vec<_>>(),
        "bytes": total,
    }))
}

fn set_image_cache(engine: &mut Engine, params: &Params) -> Output {
    use crate::guest_tools::HostSettings;
    let chosen = folder(params)?;
    if engine.downloads().all().iter().any(|d| !d.finished()) {
        return Err(CommandError::Failed(
            "Images are being downloaded; wait for them, or cancel them, first.".into(),
        ));
    }
    let to = chosen
        .clone()
        .unwrap_or_else(|| engine.host.image_cache_default.clone());
    std::fs::create_dir_all(&to)
        .map_err(|e| CommandError::Failed(format!("{}: {e}", to.display())))?;
    // A damaged settings file is replaced, rather than leaving the choice stuck; one
    // from a newer version is kept, and then nothing moves.
    let mut settings =
        HostSettings::load_to_change(&engine.host.settings).map_err(CommandError::Failed)?;
    let from = engine.host.image_cache.clone();
    let moved = if params.flag("move").unwrap_or(true) && from != to {
        crate::image_cache::move_all(&from, &to)
    } else {
        crate::image_cache::Moved::default()
    };
    settings.image_cache = chosen;
    settings
        .save(&engine.host.settings)
        .map_err(CommandError::Failed)?;
    engine.host.find_image_cache();
    Ok(json!({
        "folder": engine.host.image_cache,
        "chosen": engine.host.image_cache_chosen,
        "moved": moved.moved,
        "left": moved.left.iter().map(|(os, why)| json!({"os": os, "why": why})).collect::<Vec<_>>(),
    }))
}

fn archive(engine: &mut Engine, params: &Params) -> Output {
    let os = os(params)?;
    not_downloading(engine, os)?;
    let to = folder(params)?.unwrap_or_default();
    let path = crate::image_cache::archive(os, &engine.host.image_cache, &to)
        .map_err(CommandError::Failed)?;
    Ok(json!({"path": path}))
}

fn restore(engine: &mut Engine, params: &Params) -> Output {
    let os = os(params)?;
    not_downloading(engine, os)?;
    cache_available(engine)?;
    let from = folder(params)?.unwrap_or_default();
    let path = crate::image_cache::restore(os, &engine.host.image_cache, &from)
        .map_err(CommandError::Failed)?;
    Ok(json!({"path": path}))
}

fn remove(engine: &mut Engine, params: &Params) -> Output {
    let os = os(params)?;
    not_downloading(engine, os)?;
    let bytes =
        crate::image_cache::remove(os, &engine.host.image_cache).map_err(CommandError::Failed)?;
    Ok(json!({"freed": bytes}))
}

/// Refuses when the image folder the user chose isn't there (a drive not connected).
pub(crate) fn cache_available(engine: &Engine) -> Result<(), CommandError> {
    let cache = &engine.host.image_cache;
    if engine.host.image_cache_chosen && !cache.is_dir() {
        return Err(CommandError::Failed(format!(
            "The image folder ({}) isn't there: is its drive connected? Choose another with catalog.set-image-cache.",
            cache.display()
        )));
    }
    Ok(())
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
    cache_available(engine)?;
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
