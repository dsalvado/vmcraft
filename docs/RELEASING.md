# Releasing vmcraft

How a vmcraft release is checked, built, signed and published. Nothing has been released
yet; the release workflow (`.github/workflows/release.yml`) is written when the first
packages exist (M9). The signing pieces below already exist and are tested.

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

The release workflow runs, on the folder holding the packages:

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
`packaging/<os>/`, and built packages go to `dist/` (git-ignored).
