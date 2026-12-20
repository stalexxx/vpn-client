# admin-topcoat

Standalone Topcoat admin console (servers / 3x-ui panels, AmneziaWG, SSH keys,
setup wizard). Restored from `41f2b68^` after it was deleted in `41f2b68`
together with the other admin interfaces.

## Detached from the client core

This crate has **no dependency on the repository-root `vpn-core`** (current
client core in `../src`). Instead it vendors a frozen copy of the legacy
core it was written against:

- `core/` — `vpn-core` 0.4.1 as of `41f2b68^` (panel/AWG/SSH server
  administration API), with its embedded `core/assets/amneziawg-go-…` binary
  and `core/scripts/awg/*.sh` payloads.
- `src/admin-gpui.css` — the former `ui/admin-gpui.css`, vendored so the
  `asset!()` paths stay inside this crate.

`admin-topcoat/Cargo.toml` declares its own `[workspace]`, so building it
never pulls in (or breaks) the root workspace.

## Build & run

```sh
cargo build --manifest-path admin-topcoat/Cargo.toml

# Topcoat serves assets from a bundle next to the binary — generate it:
cd admin-topcoat && cargo topcoat asset bundle

PORT=3107 ./target/debug/admin-topcoat   # http://127.0.0.1:3107/
```

Release: `cargo topcoat asset bundle --release`, then run
`target/release/admin-topcoat` (bundle lands in `target/release/assets/`).

## Tests

```sh
cargo test --manifest-path admin-topcoat/Cargo.toml        # admin UI: 2 tests
cargo test --manifest-path admin-topcoat/core/Cargo.toml   # vendored core: 103 tests
```
