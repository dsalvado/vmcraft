//! The product's name and identity, kept in one place.
//!
//! Everything user-visible that carries the product name (window titles, the About box,
//! icons, the desktop file, AppImage metadata, config and data folders, the URL scheme)
//! reads it from here. Crates and modules use generic names, so renaming the product
//! means changing this file, the published binary names, packaging and the repository.

/// The name shown to people: window titles, menus, the About box.
pub const DISPLAY_NAME: &str = "vmcraft";

/// Reverse-DNS application ID, used for the desktop file, D-Bus names and the
/// AppStream metadata.
pub const APP_ID: &str = "io.github.dsalvado.vmcraft";

/// Folder name under the platform's config, data and cache folders
/// (for example `~/.config/vmcraft` on Linux).
pub const DIR_NAME: &str = "vmcraft";

/// URL scheme for links that open the app (for example `vmcraft://vm/<id>`).
pub const URL_SCHEME: &str = "vmcraft";

/// Extension of a VM bundle folder (for example `Windows 11.vmcraft`).
pub const BUNDLE_EXTENSION: &str = "vmcraft";

/// Extension of a move package, the one file a VM travels to another host in (for example
/// `Windows 11.vmcraftpkg`).
pub const PACKAGE_EXTENSION: &str = "vmcraftpkg";

/// Prefix of the host network interfaces vmcraft makes (bridges and taps). The network
/// helper touches no other interface. Kept short: Linux allows 15 characters a name.
pub const INTERFACE_PREFIX: &str = "vmc";

/// Name of the privileged network helper: its program (`vmcraft-netd`) and systemd
/// service.
pub const NETWORK_HELPER: &str = "vmcraft-netd";

/// Name of the host agent's systemd user service (`vmcraft-agent.service`), which
/// starts it with the computer and stops it, shutting the VMs down, at host shutdown.
pub const AGENT_SERVICE: &str = "vmcraft-agent";

/// Where the network helper is installed (`/opt/vmcraft`).
pub const INSTALL_DIR: &str = "/opt/vmcraft";

/// Where the source code and releases live.
pub const REPOSITORY: &str = "https://github.com/dsalvado/vmcraft";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_safe_for_paths_and_urls() {
        for name in [DIR_NAME, URL_SCHEME, BUNDLE_EXTENSION] {
            assert!(!name.is_empty());
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
                "{name} must be lowercase ASCII letters, digits or '-'"
            );
        }
    }

    #[test]
    fn app_id_is_reverse_dns() {
        let parts: Vec<&str> = APP_ID.split('.').collect();
        assert!(parts.len() >= 3);
        assert!(parts.iter().all(|p| !p.is_empty()));
    }
}
