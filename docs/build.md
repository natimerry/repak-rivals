# Build

## Checkout

Clone the repository with its `retoc-rivals` and `UAssetAPI` submodules.

```console
git clone --recurse-submodules https://github.com/natimerry/repak-rivals.git
cd repak-rivals
```

If you already cloned the repository, initialize the submodules from the workspace root.

```console
git submodule update --init --recursive
```

Run the Cargo commands below from the workspace root.

## Requirements

| Requirement | Notes |
| --- | --- |
| Rust | install via <https://rustup.rs/>. `rust-toolchain.toml` selects nightly. |
| [.NET 8 SDK](https://dotnet.microsoft.com/en-us/download/dotnet/8.0) | the build uses `dotnet publish` to compile the KawaiiPhysics binding, matching the release workflow |
| Windows build tools | install Visual Studio Build Tools with the Desktop development with C++ workload and a Windows SDK for the MSVC target |
| Oodle DLL/SO | repo includes expected Oodle runtime files |

## Packages

| Package | Command |
| --- | --- |
| GUI | `cargo build -p repak-gui --release` |
| current CLI | `cargo build -p retoc-rivals-cli --release` |
| retoc library | `cargo check -p retoc` |

## Run From Source

```console
cargo run -p repak-gui
cargo run -p retoc-rivals-cli -- --help
cargo run -p retoc-rivals-cli -- pack --help
```

## Checks

```console
cargo fmt --check
cargo check
cargo test
```

For a narrower CLI loop:

```console
cargo fmt -p retoc -p retoc-rivals-cli
cargo check -p retoc-rivals-cli
```

## Release Builds

```console
cargo build -p repak-gui --release
cargo build -p retoc-rivals-cli --release
```

Release binaries land under:

```text
target\release\
```

## KawaiiPhysics Binding

`retoc-rivals/build.rs` publishes `UAssetAPI/KawaiiPhysicsBinding` as a managed
`KawaiiPhysicsBinding.dll` with `PublishAot=false`. NativeAOT is intentionally
disabled because UAssetAPI relies on reflection.

The Rust side embeds the published DLL artifacts, extracts them beside the
running binary under `KawaiiPhysicsBinding/`, loads .NET through `hostfxr`, and
calls the managed `PortAsset` export directly. This avoids spawning a helper
process for every asset. If the executable directory is read-only (for example
a Nix store path), the binding is extracted to
`$XDG_CACHE_HOME/retoc-rivals/` or `~/.cache/retoc-rivals/` instead.

By default the binding is framework-dependent and requires a local .NET
runtime. The runtime config allows major-version roll-forward, so newer .NET
runtimes can satisfy the binding. The Nix package sets `DOTNET_ROOT` to a
bundled .NET 8 runtime.

Set `RETOC_KAWAII_BINDING_SELF_CONTAINED=true` when building release artifacts
if the binding should publish as a self-contained helper process. This variant
is larger and slower during KawaiiPhysics porting, but it does not require the
user to install .NET separately.

## Workspace Notes

| Path | Purpose |
| --- | --- |
| `repak-gui/` | eframe GUI |
| `retoc-rivals-cli/` | Clap CLI for current workflows |
| `retoc-rivals/` | IoStore conversion/extraction submodule |
| `UAssetAPI/` | KawaiiPhysics binding source submodule |
| `repak/` | pak parsing/writing |
| `repak_cli/` | legacy pak-only CLI source outside the Cargo workspace |
| `oodle_loader/` | Oodle loader glue |
