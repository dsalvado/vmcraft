//! Connect now's keys and the cloud-init seed of VMs made from cloud images.
//!
//! - The user's SSH key pair (Ed25519) is made once and kept in the OS keyring only
//!   ([`crate::host::Secrets`]); its public half goes into each seed.
//! - Each VM gets an SSH host key of its own, made here. Its public half is kept in the
//!   bundle (`cloud-init/config.json`), so the guest is verified from the first
//!   connection; its private half is only in the seed, which the guest reads.
//! - A clone gets a new seed: a new host key and the clone's id as instance id, so
//!   cloud-init sets the clone up again and no two VMs share a host key.

use bundle::Bundle;
use seed::{Config, keys, uuid_text};
use zeroize::Zeroizing;

use crate::host::Host;

/// The user's SSH key's name in the keyring.
pub const USER_KEY: &str = "ssh-key";
/// What the keyring's own tools show for it.
const USER_KEY_LABEL: &str = "vmcraft SSH key (Connect now)";
/// The comment on the user's public key.
const USER_KEY_COMMENT: &str = "vmcraft";
/// The comment on a VM's host key.
const HOST_KEY_COMMENT: &str = "vmcraft-host";

#[derive(Debug, thiserror::Error)]
pub enum CloudInitError {
    #[error(transparent)]
    Secrets(#[from] secrets::SecretError),
    #[error("the cloud-init seed: {0}")]
    Seed(#[from] seed::SeedError),
    #[error(transparent)]
    Bundle(#[from] bundle::BundleError),
    #[error("the VM's cloud-init settings can't be read: {0}")]
    Config(String),
    #[error("{0:?} can't be a guest user name: use lowercase letters, digits, _ and -")]
    User(String),
}

/// The user's SSH private key, made and kept in the keyring the first time.
pub fn user_private_key(host: &Host) -> Result<Zeroizing<String>, CloudInitError> {
    let store = host.secrets.store()?;
    if let Some(private) = store.get(USER_KEY)? {
        // A damaged key is reported, never silently replaced: VMs trust it.
        keys::public_of(&private, USER_KEY_COMMENT)?;
        return Ok(private);
    }
    let pair = keys::generate(USER_KEY_COMMENT)?;
    store.set(USER_KEY, USER_KEY_LABEL, &pair.private)?;
    Ok(pair.private)
}

/// The user's SSH public key line.
pub fn user_public_key(host: &Host) -> Result<String, CloudInitError> {
    Ok(keys::public_of(&user_private_key(host)?, USER_KEY_COMMENT)?)
}

/// The guest account for this host's user: their login name when it is a valid guest
/// name, else `vmcraft`.
pub fn default_guest_user() -> String {
    std::env::var("USER")
        .ok()
        .filter(|name| seed::valid_user(name))
        .unwrap_or_else(|| "vmcraft".to_owned())
}

/// Writes a seed for `bundle` with `config`'s account and keys and a new host key.
fn write(bundle: &Bundle, mut config: Config) -> Result<Config, CloudInitError> {
    let host_key = keys::generate(HOST_KEY_COMMENT)?;
    config.host_key = host_key.public.clone();
    config.check()?;
    let instance = uuid_text::Id::parse(&bundle.spec().id.to_string())
        .ok_or(seed::SeedError::Invalid("instance id"))?;
    let script = crate::guest_tools::install_script();
    let first_boot = config.install_tools.then(|| seed::FirstBoot {
        path: TOOLS_SCRIPT,
        script: &script,
    });
    let image = seed::image(&config, &host_key.private, &instance, first_boot.as_ref())?;
    let text =
        serde_json::to_string_pretty(&config).map_err(|e| CloudInitError::Config(e.to_string()))?;
    bundle.write_seed(&image, &text)?;
    Ok(config)
}

/// Where the seed writes the guest tools installer: `/var/tmp`, which Linux and FreeBSD
/// both have (nuageinit makes no folders). It is deleted once run.
const TOOLS_SCRIPT: &str = "/var/tmp/guest-tools-install.sh";

/// Gives `bundle` a seed: an account `user` that the user's key logs in to, and a host
/// key of its own; with `install_tools`, the guest tools are installed at the first boot
/// from the guest's own packages (the tools disk's `install.sh`).
pub fn seed_new(
    host: &Host,
    bundle: &Bundle,
    user: &str,
    install_tools: bool,
) -> Result<Config, CloudInitError> {
    if !seed::valid_user(user) {
        return Err(CloudInitError::User(user.to_owned()));
    }
    let config = Config {
        user: user.to_owned(),
        hostname: seed::hostname_for(&bundle.spec().name),
        authorized_keys: vec![user_public_key(host)?],
        host_key: String::new(),
        install_tools,
    };
    write(bundle, config)
}

/// The seed's settings, if `bundle` has a seed.
pub fn config_of(bundle: &Bundle) -> Result<Option<Config>, CloudInitError> {
    bundle
        .seed_config()?
        .map(|text| {
            let config: Config =
                serde_json::from_str(&text).map_err(|e| CloudInitError::Config(e.to_string()))?;
            config
                .check()
                .map_err(|e| CloudInitError::Config(e.to_string()))?;
            Ok(config)
        })
        .transpose()
}

/// Gives `clone` a seed of its own, from its source's settings `source`: the same
/// account and keys, a new host key, and its own host name and instance id.
pub fn seed_clone(clone: &Bundle, source: Config) -> Result<Config, CloudInitError> {
    let config = Config {
        hostname: seed::hostname_for(&clone.spec().name),
        // The clone's disk has them already.
        install_tools: false,
        ..source
    };
    write(clone, config)
}
