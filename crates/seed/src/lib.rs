//! cloud-init NoCloud seeds, made without outside tools.
//!
//! A seed is a small ISO 9660 volume labelled `cidata` holding `meta-data` (the instance
//! id and host name) and `user-data` (a `#cloud-config`), which cloud-init reads at the
//! guest's first boot ([`iso`]). vmcraft's seed:
//!
//! - adds a guest account with the host user's public key and passwordless sudo, and
//!   keeps the image's default account;
//! - gives the guest an SSH host key vmcraft made ([`keys`]), so the key is known before
//!   the first connection and the guest is always verified, never trusted on first use;
//! - turns password logins over SSH off; with [`Config::console_password`], gives the
//!   account a password for the console, as a SHA-512 crypt hash ([`crypt`]);
//! - with [`FirstBoot`], runs a script as root once, at the end of the first boot (the
//!   guest tools installer, for catalog images). It is written with `write_files`,
//!   base64-encoded, and run by `runcmd`, which cloud-init and FreeBSD's nuageinit both
//!   understand.
//!
//! Every value written into the YAML is checked first ([`Config::check`]): names,
//! host names and keys are limited to characters that need no quoting.

pub mod crypt;
pub mod iso;
pub mod keys;

use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

#[derive(Debug, thiserror::Error)]
pub enum SeedError {
    #[error("invalid {0}")]
    Invalid(&'static str),
    #[error("no random numbers: {0}")]
    Random(String),
}

/// The volume label cloud-init looks for.
pub const LABEL: &str = "cidata";

/// What a seed says, without the host key's private half: this is kept in the bundle
/// beside the seed, so a clone can be given a seed of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The guest account made for the host user.
    pub user: String,
    pub hostname: String,
    /// Public key lines allowed to log in as `user`.
    pub authorized_keys: Vec<String>,
    /// The guest's SSH host key, as a public key line.
    pub host_key: String,
    /// Whether the seed installs the guest tools at the first boot.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub install_tools: bool,
    /// Whether the account has a password for the console (kept in the host's keyring;
    /// the seed holds only its hash). Without one the password is locked and the account
    /// logs in with the SSH key only.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub console_password: bool,
}

/// A script run as root once, at the end of the first boot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FirstBoot<'a> {
    /// Where it is written in the guest: an absolute path in a folder every guest has
    /// (its folders aren't made), of letters, digits, `/`, `.`, `_` and `-`.
    pub path: &'a str,
    pub script: &'a str,
}

/// The longest first-boot script.
pub const MAX_SCRIPT: usize = 64 << 10;

impl FirstBoot<'_> {
    fn check(&self) -> Result<(), SeedError> {
        let path_ok = self.path.starts_with('/')
            && self.path.len() <= 200
            && !self.path.contains("..")
            && self
                .path
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'));
        if !path_ok {
            return Err(SeedError::Invalid("first-boot script path"));
        }
        if self.script.is_empty() || self.script.len() > MAX_SCRIPT {
            return Err(SeedError::Invalid("first-boot script"));
        }
        Ok(())
    }
}

/// Whether `name` can be a guest account: a lowercase letter or `_`, then up to 31
/// lowercase letters, digits, `_` or `-`; not `root`.
pub fn valid_user(name: &str) -> bool {
    let mut bytes = name.bytes();
    name.len() <= 32
        && name != "root"
        && bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b == b'_')
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
}

/// A host name from a VM name: lowercase letters, digits and `-`, at most 63, never
/// empty.
pub fn hostname_for(vm_name: &str) -> String {
    let mut name = String::new();
    for c in vm_name.chars().flat_map(char::to_lowercase) {
        if c.is_ascii_alphanumeric() {
            name.push(c);
        } else if !name.ends_with('-') && !name.is_empty() {
            name.push('-');
        }
    }
    let name: String = name.trim_end_matches('-').chars().take(63).collect();
    let name = name.trim_end_matches('-');
    if name.is_empty() {
        "vm".to_owned()
    } else {
        name.to_owned()
    }
}

fn valid_hostname(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 63
        && !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Config {
    pub fn check(&self) -> Result<(), SeedError> {
        if !valid_user(&self.user) {
            return Err(SeedError::Invalid("guest user name"));
        }
        if !valid_hostname(&self.hostname) {
            return Err(SeedError::Invalid("host name"));
        }
        if self.authorized_keys.is_empty()
            || self.authorized_keys.len() > 16
            || !self.authorized_keys.iter().all(|k| keys::valid_public(k))
        {
            return Err(SeedError::Invalid("authorized key"));
        }
        if !keys::valid_public(&self.host_key) {
            return Err(SeedError::Invalid("host key"));
        }
        Ok(())
    }
}

/// The `meta-data` file: the instance id (a new one makes cloud-init run again) and the
/// host name.
pub fn meta_data(instance_id: &uuid_text::Id, hostname: &str) -> String {
    format!(
        "instance-id: {}\nlocal-hostname: {hostname}\n",
        instance_id.0
    )
}

/// An instance id: a UUID's text, checked.
pub mod uuid_text {
    /// Lowercase hex digits and `-`, 36 characters.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct Id(pub(crate) String);

    impl Id {
        pub fn parse(text: &str) -> Option<Self> {
            (text.len() == 36
                && text
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b) || b == b'-'))
            .then(|| Self(text.to_owned()))
        }
    }
}

/// The `user-data` file for `config`, with the host key's private half, the script to
/// run at the first boot, if any, and the console password's hash, if any. A config
/// with a console password but no hash (a clone's) leaves the password the disk has.
pub fn user_data(
    config: &Config,
    host_private: &str,
    first_boot: Option<&FirstBoot<'_>>,
    password_hash: Option<&str>,
) -> Result<Zeroizing<String>, SeedError> {
    config.check()?;
    if password_hash.is_some_and(|hash| !config.console_password || !crypt::is_hash(hash)) {
        return Err(SeedError::Invalid("console password hash"));
    }
    if let Some(first_boot) = first_boot {
        first_boot.check()?;
    }
    if !host_private.is_ascii() || keys::public_of(host_private, "check").is_err() {
        return Err(SeedError::Invalid("host private key"));
    }
    let mut text = Zeroizing::new(String::from("#cloud-config\n"));
    text.push_str(&format!("hostname: {}\n", config.hostname));
    text.push_str("users:\n  - default\n");
    text.push_str(&format!("  - name: {}\n", config.user));
    text.push_str("    sudo: \"ALL=(ALL) NOPASSWD:ALL\"\n");
    if config.console_password {
        text.push_str("    lock_passwd: false\n");
        if let Some(hash) = password_hash {
            text.push_str(&format!("    passwd: \"{hash}\"\n"));
        }
    } else {
        text.push_str("    lock_passwd: true\n");
    }
    text.push_str("    ssh_authorized_keys:\n");
    for key in &config.authorized_keys {
        text.push_str(&format!("      - {key}\n"));
    }
    text.push_str("ssh_pwauth: false\nssh_deletekeys: true\nssh_genkeytypes: [ed25519]\nssh_keys:\n  ed25519_private: |\n");
    for line in host_private.lines() {
        text.push_str("    ");
        text.push_str(line);
        text.push('\n');
    }
    text.push_str(&format!("  ed25519_public: {}\n", config.host_key));
    if let Some(first_boot) = first_boot {
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(first_boot.script);
        let path = first_boot.path;
        text.push_str(&format!(
            "write_files:\n  - path: {path}\n    permissions: '0700'\n    encoding: b64\n    content: {encoded}\nruncmd:\n  - sh {path}; rm -f {path}\n"
        ));
    }
    Ok(text)
}

/// The seed image for `config`: an ISO 9660 volume labelled `cidata`.
pub fn image(
    config: &Config,
    host_private: &str,
    instance_id: &uuid_text::Id,
    first_boot: Option<&FirstBoot<'_>>,
    password_hash: Option<&str>,
) -> Result<Zeroizing<Vec<u8>>, SeedError> {
    let user_data = user_data(config, host_private, first_boot, password_hash)?;
    let meta_data = meta_data(instance_id, &config.hostname);
    Ok(Zeroizing::new(iso::image(
        LABEL,
        &[
            ("USER-DATA", user_data.as_bytes()),
            ("META-DATA", meta_data.as_bytes()),
        ],
    )?))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn config() -> (Config, keys::KeyPair) {
        let host = keys::generate("vm").unwrap();
        let user = keys::generate("me").unwrap();
        (
            Config {
                user: "dsal".into(),
                hostname: hostname_for("Web Server 2"),
                authorized_keys: vec![user.public],
                host_key: host.public.clone(),
                install_tools: false,
                console_password: false,
            },
            host,
        )
    }

    #[test]
    fn user_data_has_the_account_and_host_key() {
        let (config, host) = config();
        let text = user_data(&config, &host.private, None, None).unwrap();
        assert!(text.starts_with("#cloud-config\nhostname: web-server-2\n"));
        assert!(text.contains("  - name: dsal\n"));
        assert!(text.contains(&format!("      - {}\n", config.authorized_keys[0])));
        assert!(text.contains(concat!("    -----BEGIN OPENSSH PRIVATE", " KEY-----\n")));
        assert!(
            text.contains("ssh_genkeytypes: [ed25519]\n"),
            "the schema needs one type"
        );
        assert!(text.contains(&format!("  ed25519_public: {}\n", config.host_key)));
        let id = uuid_text::Id::parse("123e4567-e89b-12d3-a456-426614174000").unwrap();
        assert_eq!(
            meta_data(&id, "web"),
            "instance-id: 123e4567-e89b-12d3-a456-426614174000\nlocal-hostname: web\n"
        );
        assert!(image(&config, &host.private, &id, None, None).is_ok());
        assert!(!text.contains("runcmd"));
    }

    #[test]
    fn values_that_could_break_the_yaml_are_refused() {
        let (config, host) = config();
        for user in ["root", "Dsal", "1x", "a b", "a:b", "", &"a".repeat(33)] {
            let bad = Config {
                user: user.into(),
                ..config.clone()
            };
            assert!(
                user_data(&bad, &host.private, None, None).is_err(),
                "{user}"
            );
        }
        let bad = Config {
            authorized_keys: vec!["ssh-ed25519 AAAA\n- evil".into()],
            ..config.clone()
        };
        assert!(user_data(&bad, &host.private, None, None).is_err());
        let bad = Config {
            authorized_keys: vec![],
            ..config.clone()
        };
        assert!(user_data(&bad, &host.private, None, None).is_err());
        assert!(user_data(&config, "not a key", None, None).is_err());
        assert!(uuid_text::Id::parse("x\ninstance-id: y").is_none());
    }

    #[test]
    fn a_first_boot_script_is_written_and_run_once() {
        use base64::Engine as _;
        let (config, host) = config();
        let script = "#!/bin/sh\necho 'hi: there'\n";
        let first = FirstBoot {
            path: "/var/tmp/tools.sh",
            script,
        };
        let text = user_data(&config, &host.private, Some(&first), None).unwrap();
        let encoded = base64::engine::general_purpose::STANDARD.encode(script);
        assert!(text.ends_with(&format!(
            "write_files:\n  - path: /var/tmp/tools.sh\n    permissions: '0700'\n    encoding: b64\n    content: {encoded}\nruncmd:\n  - sh /var/tmp/tools.sh; rm -f /var/tmp/tools.sh\n"
        )));
        // Paths that could break the YAML or the command, and empty or huge scripts.
        for path in [
            "tools.sh",
            "/tmp/a b",
            "/tmp/a;b",
            "/tmp/a\nb",
            "/tmp/../etc/x",
            "",
        ] {
            let bad = FirstBoot { path, script };
            assert!(
                user_data(&config, &host.private, Some(&bad), None).is_err(),
                "{path:?}"
            );
        }
        let huge = "x".repeat(MAX_SCRIPT + 1);
        for script in ["", huge.as_str()] {
            let bad = FirstBoot {
                path: "/var/tmp/tools.sh",
                script,
            };
            assert!(user_data(&config, &host.private, Some(&bad), None).is_err());
        }
        // The settings record it, and older settings without it still read.
        let with = Config {
            install_tools: true,
            ..config.clone()
        };
        let json = serde_json::to_string(&with).unwrap();
        assert!(json.contains("\"install_tools\":true"));
        let old = serde_json::to_string(&config).unwrap();
        assert!(!old.contains("install_tools"));
        assert_eq!(serde_json::from_str::<Config>(&old).unwrap(), config);
    }

    #[test]
    fn host_names_come_from_vm_names() {
        assert_eq!(hostname_for("Web Server (2)"), "web-server-2");
        assert_eq!(hostname_for("---"), "vm");
        assert_eq!(hostname_for("Ünïcode"), "n-code");
        assert_eq!(hostname_for(&"a".repeat(100)).len(), 63);
        assert!(valid_user("_x-1") && !valid_user("-x"));
    }

    #[test]
    fn a_console_password_goes_in_as_its_hash_only() {
        let (config, host) = config();
        let locked = user_data(&config, &host.private, None, None).unwrap();
        assert!(locked.contains("    lock_passwd: true\n"));
        assert!(!locked.contains("passwd: \""));

        let with = Config {
            console_password: true,
            ..config.clone()
        };
        let hash = crypt::hash_password("Tr0ub4dor-and-3").unwrap();
        let text = user_data(&with, &host.private, None, Some(&hash)).unwrap();
        assert!(text.contains(&format!(
            "    lock_passwd: false\n    passwd: \"{hash}\"\n    ssh_authorized_keys:\n"
        )));
        assert!(!text.contains("Tr0ub4dor"));
        assert!(
            text.contains("ssh_pwauth: false\n"),
            "still no passwords over SSH"
        );

        // A clone's seed keeps the password its disk has: unlocked, no new hash.
        let clone = user_data(&with, &host.private, None, None).unwrap();
        assert!(clone.contains("    lock_passwd: false\n    ssh_authorized_keys:\n"));

        // Anything but a hash, or a hash without the setting, is refused.
        for bad in ["Tr0ub4dor-and-3", "$6$x$y\n    sudo: ALL", ""] {
            assert!(
                user_data(&with, &host.private, None, Some(bad)).is_err(),
                "{bad:?}"
            );
        }
        assert!(user_data(&config, &host.private, None, Some(&hash)).is_err());
    }
}
