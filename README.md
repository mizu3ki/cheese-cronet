# Cheese Cronet

Rust bindings and NaiveProxy CONNECT support for SagerNet's Cronet.

- `cheese-cronet-sys` exposes the C ABI and links Cronet.
- `cheese-cronet` owns the Cronet engine, callbacks and async streams.
- `cheese-naive` exposes authenticated HTTP/2 and HTTP/3 CONNECT. The caller
  supplies network dialers and inbound routing.

## Link the released library

Enable `download-binaries` on the crate you use. The build script selects a
static library by Cargo's target triple, checks SHA-256 against the pinned
Release's `SHA256SUMS`, and caches it under the Cargo home directory.
`CHEESE_CRONET_CACHE_DIR` can override the cache path. Set
`CHEESE_CRONET_LIB_DIR` to an unpacked matching bundle for local or offline
builds.

The Windows archives use the static MSVC CRT. Consumers targeting Windows
MSVC must set `-C target-feature=+crt-static` in their Cargo configuration.

## Build from source

Without `download-binaries`, install the tools expected by the pinned
NaiveProxy checkout, including Bash, Python 3, Ninja and the platform SDK.
On Windows, the build uses Bash from Git for Windows. If Bash is installed
in a different location, set `CHEESE_CRONET_BASH` to its absolute executable path.
Then run:

```sh
git submodule update --init --checkout third_party/naiveproxy
cargo build --locked
```

This calls NaiveProxy's `get-clang.sh` directly and then builds
`cronet_static` with GN and Ninja. The source-build prerequisites and native
build hosts follow the upstream scripts. The release workflow drives the
target matrix from `crates/cheese-cronet-sys/targets.json`.

Set `CHEESE_CRONET_SCCACHE=1` with `sccache` on `PATH` to reuse C and C++
compilation results between source builds.

Run **Build static Cronet** manually to check and collect CI artifacts. A Git
tag matching `crates/cheese-cronet-sys/release-tag.txt` publishes the matched
static libraries and corresponding source to GitHub Releases.

## Publish the Rust crates

Register `mizu3ki/cheese-cronet` and `publish-crates.yml` as a GitHub Trusted
Publisher in the crates.io settings for each crate. Leave the environment field
blank to match the publish job.

Update the crate version and any corresponding workspace dependency versions,
then push a `rust-v*` tag, such as `rust-v0.1.1`. The **Publish Rust crates**
workflow tests a fresh `download-binaries` build using the GitHub Release
pinned in `crates/cheese-cronet-sys/release-tag.txt`. After the tests pass,
the workflow exchanges its GitHub OIDC identity for a short-lived crates.io
token and publishes the workspace crates. Keep the pinned release when the
existing static libraries still work with the updated crates.

When an update needs new static libraries, publish the pinned GitHub Release
before pushing the Rust tag. If crate publication is interrupted, rerun the
failed job to publish any remaining versions.
