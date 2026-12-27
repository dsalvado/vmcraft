//! Help text, written from the command registry so it never drifts from the commands.

use std::fmt::Write;

use engine::commands::{Command, Implementation, ParamKind, Registry};

/// The program name people type.
pub const PROGRAM: &str = env!("CARGO_BIN_NAME");

fn words(id: &str) -> String {
    id.replace('.', " ")
}

fn planned(command: &Command) -> Option<&'static str> {
    match command.implementation {
        Implementation::Planned(milestone) => Some(milestone),
        Implementation::Ready(_) => None,
    }
}

pub fn overview(registry: &Registry) -> String {
    let name = vm_core::branding::DISPLAY_NAME;
    let version = env!("CARGO_PKG_VERSION");
    let mut text = format!(
        "{name} {version}: virtual machines on QEMU.\n\n\
         Usage: {PROGRAM} <group> <action> [arguments] [--json]\n       \
         {PROGRAM} help <group> <action>\n       \
         {PROGRAM} verify <file>       check a download against the release's signed SHA256SUMS\n       \
         {PROGRAM} commands [--json]   list every command and its parameters\n"
    );
    let width = registry
        .commands()
        .iter()
        .map(|c| c.id.len())
        .max()
        .unwrap_or(0);
    let mut group = "";
    for command in registry.commands() {
        let this_group = command.id.split('.').next().unwrap_or_default();
        if this_group != group {
            group = this_group;
            let _ = write!(text, "\n{} commands:\n", heading(group));
        }
        let note = planned(command)
            .map(|m| format!("(planned for {m}) "))
            .unwrap_or_default();
        let _ = writeln!(
            text,
            "  {:width$}  {note}{}",
            words(command.id),
            command.description
        );
    }
    text.push_str(
        "\nOptions:\n  \
         --json          print results as JSON\n  \
         -h, --help      show help\n  \
         -V, --version   show the version\n",
    );
    text
}

fn heading(group: &str) -> String {
    match group {
        "vm" => "VM".into(),
        _ => {
            let mut chars = group.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().chain(chars).collect())
                .unwrap_or_default()
        }
    }
}

fn placeholder(kind: ParamKind) -> String {
    match kind {
        ParamKind::Text { .. } | ParamKind::Paragraph { .. } => "<text>".into(),
        ParamKind::Path => "<path>".into(),
        ParamKind::Integer { min, max } => format!("<{min}-{max}>"),
        ParamKind::Bool => "[=true|false]".into(),
        ParamKind::Choice(choices) => format!("<{}>", choices.join("|")),
    }
}

pub fn command(command: &Command) -> String {
    let mut text = format!(
        "{}: {}\n{}\n",
        words(command.id),
        command.label,
        command.description
    );
    if let Some(milestone) = planned(command) {
        let _ = writeln!(text, "Not yet implemented (planned for {milestone}).");
    }
    if let Some(shortcut) = command.shortcut {
        let _ = writeln!(text, "Shortcut in the desktop app: {shortcut}.");
    }
    // `verify <file>` finds the sums and signature beside the file.
    let verify = command.id == "release.verify";
    let invoked = if verify {
        crate::args::VERIFY_ALIAS.to_owned()
    } else {
        words(command.id)
    };
    let _ = write!(text, "\nUsage: {PROGRAM} {invoked}");
    let positional = |name: &str| !verify || name == "file";
    for param in command
        .params
        .iter()
        .filter(|p| p.required && positional(p.name))
    {
        let _ = write!(text, " <{}>", param.name);
    }
    if command
        .params
        .iter()
        .any(|p| !p.required || !positional(p.name))
    {
        text.push_str(" [options]");
    }
    text.push('\n');
    if command.params.is_empty() {
        return text;
    }
    text.push_str("\nArguments:\n");
    let lines: Vec<(String, String)> = command
        .params
        .iter()
        .map(|p| {
            let gap = if matches!(p.kind, ParamKind::Bool) {
                ""
            } else {
                " "
            };
            let left = format!("--{}{gap}{}", p.name, placeholder(p.kind));
            let mut right = p.doc.to_owned();
            if p.required && positional(p.name) {
                right.push_str(" Required.");
            }
            if let Some(default) = p.default {
                let _ = write!(right, " Default: {default}.");
            }
            (left, right)
        })
        .collect();
    let width = lines.iter().map(|(l, _)| l.len()).max().unwrap_or(0);
    for (left, right) in lines {
        let _ = writeln!(text, "  {left:width$}  {right}");
    }
    if verify {
        text.push_str(
            "\nSHA256SUMS and SHA256SUMS.sig are looked for beside the file unless given.\n",
        );
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overview_lists_every_command() {
        let registry = Registry::default();
        let text = overview(&registry);
        for command in registry.commands() {
            assert!(
                text.contains(&words(command.id)),
                "{} is missing",
                command.id
            );
        }
        assert!(text.contains("VM commands:"));
        assert!(text.contains("(planned for after v1.0)"));
    }

    #[test]
    fn command_help_documents_parameters() {
        let registry = Registry::default();
        let create = registry.get("vm.create").unwrap();
        let text = command(create);
        assert!(
            text.contains("Usage: vmcraft-cli vm create <folder> <name> [options]"),
            "{text}"
        );
        assert!(text.contains("--firmware <bios|uefi|uefi-secure-boot>"));
        assert!(text.contains("Default: 2048."));
        assert!(text.contains("Shortcut in the desktop app: Ctrl+N."));
        let verify = command(registry.get("release.verify").unwrap());
        assert!(
            verify.contains("Usage: vmcraft-cli verify <file> [options]"),
            "{verify}"
        );
    }
}
