# Security policy

vmcraft runs virtual machines through a privileged host agent, keeps connection
credentials, and can be used remotely from a browser, so security problems matter.
Thank you for reporting them responsibly.

## Supported versions

vmcraft has no releases yet. Once it does, only the latest release will receive security
fixes; please update through craft-launcher before reporting.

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

- **The host agent**: anything that lets a user, a VM or a remote client make it do
  privileged work without the polkit permission that work requires.
- **Remote access**: bypassing login or roles in the web build, session or API token
  theft, or the agent listening beyond localhost without remote access being turned on.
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
publishes `SHA256SUMS`, which craft-launcher reads. Releases may also be signed with an
Ed25519 key; this is still to be agreed with the Craft suite maintainers.

To check a download by hand, compare it with the release's `SHA256SUMS`:

```sh
sha256sum --check SHA256SUMS
```
