# Security policy

vmcraft runs virtual machines through a privileged host agent, keeps connection
credentials, and can be used remotely from a browser, so security problems matter.
Thank you for reporting them responsibly.

## Supported versions

vmcraft has no releases yet; the first will be the 0.9.0 beta. Once there are releases,
only the latest will receive security fixes; please update through craft-launcher
before reporting.

| Version | Supported |
|---|---|
| Latest release | Yes |
| Older releases | No |

## Reporting a vulnerability

**Please do not open a public issue for a security problem.** Report it privately
through GitHub instead:

1. Go to the repository's Security tab.
2. Choose **Report a vulnerability**.
3. Describe the problem, how to reproduce it, which version you used, and what an
   attacker could do with it.

Only the maintainers see the report. vmcraft is maintained in people's own time, so
please allow:

- **7 days** for a first reply,
- **30 days** for a fix or a plan, depending on severity.

Once a fix is released, the report is published as a GitHub security advisory, crediting
you unless you prefer otherwise.

## What is in scope

Of particular interest:

- **The network helper** (`vmcraft-netd`, the one part that runs as root): anything
  that lets a user or a VM make it touch an interface, firewall table or file that
  isn't vmcraft's, act for another user, or act without the polkit permission the
  request needs.
- **The host agent**: anything that lets a user, a VM or a remote client make it do
  privileged work without the polkit permission that work requires.
- **Remote access**: the agent listening beyond your own account. In v1.0 its API is
  local only, a Unix socket in your private runtime folder. Later, with remote access:
  bypassing login or roles in the web build, or session or API token theft.
- **Credentials**: saved SSH/RDP passwords, host agent tokens or remote access keys
  leaving the OS keyring, or appearing in logs, VM bundles, exports or crash reports.
- **Connections**: SSH host keys or TLS certificates not being verified, or a fallback
  to an unencrypted connection.
- **Files**: a VM bundle being able to write outside the folder you chose when it is
  imported or moved from another host (path traversal).
- **Guest input**: data from a guest (guest agent replies, display or network traffic)
  crashing vmcraft or affecting the host through vmcraft's code.

Out of scope: problems that need an attacker who already controls your user account or
computer, and bugs in the programs and libraries vmcraft uses, including QEMU and KVM
(please report those upstream, and tell us if vmcraft needs to update).

## How releases are checked

vmcraft does not update itself: craft-launcher installs and updates it. Each release
publishes `SHA256SUMS`, which craft-launcher reads, and `SHA256SUMS.sig`, an Ed25519
signature over it made with the maintainers' release key. The public key is built into
vmcraft and published in the repository as `packaging/release-key.pub`.

To check a download by hand, first check the signature, then the checksums:

```sh
openssl pkeyutl -verify -pubin -inkey release-key.pub -rawin \
    -in SHA256SUMS -sigfile SHA256SUMS.sig
sha256sum --check --ignore-missing SHA256SUMS
```

The first command must print `Signature Verified Successfully`. If it doesn't, don't use
the download, and please report it as described above.
