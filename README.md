# VPN Client

VPN client for macOS, Windows, Android and Linux. Import configuration links or subscriptions to connect through Xray or AmneziaWG.

## VPN Client

Install Rust and Native Shell CLI 0.10.1 (`nsh upgrade stable`). From the repository root:

```sh
nsh check vpn-client
nsh test vpn-client
./scripts/build-vpn-pkg.sh  # macOS
./scripts/build-vpn-win.sh  # Windows x64 MSI and ZIP
```

The macOS build needs Xcode and Xray with GeoIP/GeoSite data; set `XRAY_BIN` and `GEO_DIR` if needed. The Windows cross-build needs `cargo-xwin`, the `x86_64-pc-windows-msvc` Rust target, LLVM, NSIS (`makensis`) and msitools (`wixl`). Install the MSI and use its shortcut to launch the client with the privileges required for TUN. Disconnect and quit before upgrading or uninstalling.

See the [VPN Client guide](vpn-client/README.md), [Android guide](android-client/README.md), and [release instructions](docs/release.md).

## Legacy clients and development

```sh
cargo test
cargo run --manifest-path legacy-gpui-client/Cargo.toml  # Legacy GPUI
cargo run --manifest-path legacy-tauri-client/Cargo.toml  # Legacy Tauri
cargo run --bin vpn-tui
```

On macOS, TUN uses a privileged helper installed with system authorization. The helper socket is restricted to the installing user, but other processes running as that user can access it.
