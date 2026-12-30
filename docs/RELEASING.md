# Releasing vmcraft

How a vmcraft release is checked, built, signed and published. The release workflow,
`.github/workflows/release.yml`, does all of it from a version tag.

## Making a release

1. Set the version in `[workspace.package]` in the top-level `Cargo.toml` (numbers
   only, e.g. `1.0.0`), update `ROADMAP.md` and the guide's
   `docs/guide/known-issues.md` (the release notes link to it), and commit on `main`
   with the gate passing.
2. Optionally, try the release first: **Actions › Release › Run workflow** on `main`
   runs everything except signing and publishing (a dry run), so a failing package
   test shows up before there is a tag.
3. Tag the commit and push the tag:
   ```sh
   git tag -s v1.0.0 -m "vmcraft 1.0.0"
   git push origin v1.0.0
   ```
   The tag must be `v` and the version in `Cargo.toml`, or the workflow stops.

The workflow then:

| Job | What it does |
| --- | --- |
| build (first, second) | Builds the packages twice, on two runners, from a clean checkout with `SOURCE_DATE_EPOCH` set to the commit's time. No build cache. |
| reproducible | Compares the two builds' SHA-256 sums; any difference stops the release. |
| test-install (ubuntu-24.04, fedora-43) | Installs the deb in an Ubuntu 24.04 VM and the rpm in a Fedora 43 VM, checks them, removes them and checks they're gone (`packaging/linux/test-install.sh`, below). |
| publish | Only for a tag, after the others pass: writes and signs `SHA256SUMS`, then makes the GitHub release with the packages. A version below 1.0.0 is a pre-release. |

A failed job publishes nothing. To redo a release, fix the problem, delete the tag
(`git push origin :v0.9.0`, then `git tag -d v0.9.0`) and tag the fixed commit.

## The package tests

`packaging/linux/test-install.sh <package> <cloud-image>` boots a throwaway VM from a
cloud image (through a copy-on-write overlay, so the image is only read), with QEMU's
user networking. cloud-init fetches its settings, the package and the checks
(`packaging/linux/test-install-checks.sh`) from a web server on this computer's
loopback. Inside the VM, as root, the checks:

- install the package with the system's own tool (apt or dnf), which pulls its
  dependencies;
- check that the programs run, the network helper's service runs and listens, the
  polkit policy is in place, the package's files are unchanged, and (on Ubuntu) the TPM
  rules are in swtpm's AppArmor profile;
- turn the background service on for a user with `vmcraft-agent --install-service`,
  check it runs the package's unit, run a command through it, and check it reaches the
  network helper; then turn it off;
- remove the package and check that the programs, services, policy and TPM rules are
  gone.

Their results come back on the VM's second serial port; the script passes only if the
last says PASS. `packaging/linux/cloud-image.sh <ubuntu-24.04|fedora-43> <folder>`
downloads the images the workflow uses, pinned to one published file each and checked
by SHA-256. To run a test locally (KVM makes it take about two minutes):

```sh
eval "$(packaging/linux/cloud-image.sh ubuntu-24.04 ~/images)"
packaging/linux/test-install.sh dist/vmcraft-*-linux-x86_64.deb "$CLOUD_IMAGE"
```

`KEEP=1` keeps the work folder with the VM's console log; `TIMEOUT` (seconds) changes
the 20-minute limit.

`CHECKS=first-run` runs `packaging/linux/first-run-checks.sh` in the VM instead: it
times a first run on the fresh system, from installing the deb with the packages it
recommends, through the fixes `host readiness` names, to a first VM running (the polish
bar's "ready in under 5 minutes"; the numbers are in `docs/polish-bar.md`). Run it on
the deb of each release before tagging.

## What a release contains

- The packages, built by `packaging/linux/package.sh` (see BUILDING.md):
  `vmcraft-<version>-linux-x86_64.AppImage`, `.deb` and `.rpm`.
- `SHA256SUMS`: one line per package, in `sha256sum` format. craft-launcher reads it to
  install and update vmcraft; vmcraft never updates itself.
- `SHA256SUMS.sig`: an Ed25519 signature over the exact bytes of `SHA256SUMS`, made with
  the maintainers' private release key.

The checksums show a download wasn't damaged; the signature shows it came from the
maintainers, even if someone managed to change files on the release page. Signing is on
by default and can be turned off (see below).

## How the signature is checked

- **vmcraft:** the public half of the key is built in (`RELEASE_PUBLIC_KEY` in
  `crates/release-verify/src/lib.rs`). The `release-verify` crate checks the signature
  before it reads `SHA256SUMS`, then checks each file's SHA-256 against its line. A
  `vmcraft-cli verify <file>` command uses it.
- **By hand:** with `packaging/release-key.pub` from the repository, see SECURITY.md.
- **craft-launcher:** reads `SHA256SUMS` today. Whether it could also check the
  signature is one of the open questions for the ArtCraft maintainers.

## One-time setup

1. **Make the key**, on your own computer:
   ```sh
   packaging/new-signing-key.sh
   ```
   It saves the private key in `~/.config/vmcraft-release/release-signing-key.pem`
   (readable only by you), writes the public key to `packaging/release-key.pub`, and
   prints the public key in base64.
2. **Back up the private key** somewhere safe and offline (a password manager or an
   encrypted USB stick). Never commit it.
3. **Build the public key in:** paste the base64 key into `RELEASE_PUBLIC_KEY` in
   `crates/release-verify/src/lib.rs`, and commit it with `packaging/release-key.pub`.
4. **Store the private key as a repository secret:**
   ```sh
   gh secret set RELEASE_SIGNING_KEY < ~/.config/vmcraft-release/release-signing-key.pem
   ```

## Signing a release

The release workflow's publish job runs, on the folder holding the packages:

```sh
PUBLIC_KEY=<the base64 public key> packaging/sign-release.sh dist/ <private-key.pem>
```

It writes `SHA256SUMS`, signs it, and checks the new signature against `PUBLIC_KEY`, so a
release signed with the wrong key stops here instead of reaching users.

## Turning signing off

Set the repository variable `SIGN_RELEASES` to `false` (Settings › Secrets and variables
› Actions › Variables, or `gh variable set SIGN_RELEASES --body false`). The release
workflow passes it to `sign-release.sh`, which then writes `SHA256SUMS` only. Set it back
to `true`, or delete it, to sign again. Locally, the same works as
`SIGN_RELEASES=false packaging/sign-release.sh dist/`.

## If the key leaks or is lost

Make a new key (step 1 of the setup), build in and publish the new public key, replace
the secret, and say so in the next release notes. Releases signed with the old key can
then no longer be checked with the new build's key; checksums still work.

## Release builds

Build from a clean checkout with `SOURCE_DATE_EPOCH` set to the commit's time (see
BUILDING.md), on Ubuntu 24.04 for the AppImage. Packaging scripts live under
`packaging/<os>/`, and built packages go to `dist/` (git-ignored). The same commit
built the same way gives the same packages, byte for byte; the workflow checks this on
every release. Anyone can check a release the same way: check out the tag, build with
`SOURCE_DATE_EPOCH=$(git log -1 --format=%ct) packaging/linux/package.sh` on Ubuntu
24.04 with the stable Rust of the release's date, and compare the sums with
`SHA256SUMS`.
