# Test data

Made by `packaging/sign-release.sh` with a throwaway Ed25519 key created by
`packaging/new-signing-key.sh`. Only the public half is kept (`test-key.pub.b64`); the
private half was deleted, so these files can't be used to sign anything else.

To make new ones: create a key in a temporary folder, put `hello.txt` in a release
folder, run `PUBLIC_KEY=<base64> packaging/sign-release.sh <folder> <key.pem>`, and copy
`hello.txt`, `SHA256SUMS`, `SHA256SUMS.sig` and the base64 public key here.
