//! Checking vmcraft release downloads.

use std::fs::File;
use std::io::Read;
use std::path::Path;

use release_verify::{MAX_SUMS_LEN, release_key, verify_sums};
use serde_json::json;

use super::{Command, CommandError, Implementation, Output, ParamKind, ParamSpec, Params, always};
use crate::Engine;

const PARAMS: &[ParamSpec] = &[
    ParamSpec::required("file", ParamKind::Path, "The downloaded file to check."),
    ParamSpec::required("sums", ParamKind::Path, "The release's SHA256SUMS."),
    ParamSpec::required(
        "signature",
        ParamKind::Path,
        "The release's SHA256SUMS.sig.",
    ),
];

pub fn commands() -> Vec<Command> {
    vec![Command {
        id: "release.verify",
        label: "Verify Download",
        description: "Checks a vmcraft download against the release's signed SHA256SUMS.",
        shortcut: None,
        params: PARAMS,
        enabled: always,
        implementation: Implementation::Ready(verify),
    }]
}

/// Reads at most `limit` bytes; a longer file is an error.
fn read_capped(path: &Path, limit: usize) -> Result<Vec<u8>, CommandError> {
    let file =
        File::open(path).map_err(|e| CommandError::Failed(format!("{}: {e}", path.display())))?;
    let mut bytes = Vec::new();
    file.take(u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| CommandError::Failed(format!("{}: {e}", path.display())))?;
    if bytes.len() > limit {
        return Err(CommandError::Failed(format!(
            "{} is too large",
            path.display()
        )));
    }
    Ok(bytes)
}

fn verify(_engine: &mut Engine, params: &Params) -> Output {
    let path = |name: &str| {
        params
            .path(name)
            .ok_or_else(|| CommandError::Failed(format!("{name} is missing")))
    };
    let (file, sums, signature) = (path("file")?, path("sums")?, path("signature")?);
    let key = release_key().map_err(CommandError::failed)?;
    let checked = verify_sums(
        &read_capped(&sums, MAX_SUMS_LEN)?,
        &read_capped(&signature, 64)?,
        &key,
    )
    .map_err(CommandError::failed)?;
    let name = file
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| CommandError::Failed("the file has no name".into()))?;
    let reader =
        File::open(&file).map_err(|e| CommandError::Failed(format!("{}: {e}", file.display())))?;
    checked.check(&name, reader).map_err(CommandError::failed)?;
    Ok(json!({"file": name, "verified": true}))
}
