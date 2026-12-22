# Vendored crates

Patched copies of upstream crates, wired in through `[patch.crates-io]` in the workspace
`Cargo.toml`. Keep each patch minimal and drop it once upstream has the change.

## ironrdp-pdu 0.12.0

Accepts licensing keys of 511 bits (`src/crypto/rsa.rs`). Upstream refuses an RSA modulus of fewer
than 512 bits, but the key built into xrdp 0.9 (Ubuntu 24.04, for one) is 64 bytes long with its top
bit clear, so connecting to it fails with "RSA public key modulus is shorter than 512 bits". The
patch rounds the length up to whole bytes before comparing.
