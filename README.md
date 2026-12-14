# Cheese Cronet

Rust bindings and NaiveProxy CONNECT support for SagerNet's Cronet.

| Crate | API |
| --- | --- |
| [`cheese-naive`](https://docs.rs/cheese-naive) | Authenticated HTTP/2 and HTTP/3 CONNECT client and server. The caller supplies dialers and routing. |
| [`cheese-cronet`](https://docs.rs/cheese-cronet) | Async Cronet engine and CONNECT streams with Tokio I/O. |
| [`cheese-cronet-sys`](https://docs.rs/cheese-cronet-sys) | Raw Cronet C ABI and native linking. |

## Use NaiveProxy from Rust

```sh
cargo add cheese-naive
```

The client takes a dialer for the proxy socket, a TLS server name for
certificate verification, and a CONNECT authority for the tunnel destination.
The server authenticates each request before handing its authority to the
routing callback. See the [client and server examples](https://docs.rs/cheese-naive).

## Link the released library

The default `download-binaries` feature on all three crates selects a static
library by Cargo's target triple and the native version in `release-tag.txt`.
The build script checks the archive against the pinned release's `SHA256SUMS`
and caches the unpacked bundle under the Cargo home directory. The
[target matrix](https://github.com/mizu3ki/cheese-cronet/blob/master/crates/cheese-cronet-sys/targets.json)
covers Linux GNU and musl, OpenWrt, Windows MSVC, macOS, iOS, tvOS, and Android.
Exact triples and bundles are listed in the matrix and in
[GitHub Releases](https://github.com/mizu3ki/cheese-cronet/releases).

| Environment variable | Effect |
| --- | --- |
| `CHEESE_CRONET_CACHE_DIR` | Overrides the native bundle cache, usually `$CARGO_HOME/cheese-cronet` or `$HOME/.cargo/cheese-cronet`. |
| `CHEESE_CRONET_LIB_DIR` | Uses a matching unpacked bundle from this directory. Keep `download-binaries` enabled. |

An offline build in this mode needs either a populated native bundle cache or
`CHEESE_CRONET_LIB_DIR`. Cargo's `--offline` option only controls Cargo's own
network access.

The Windows libraries use the static MSVC CRT. For Windows MSVC targets, add
this setting to the consuming project's `.cargo/config.toml`.

```toml
[target.'cfg(all(windows, target_env = "msvc"))']
rustflags = ["-C", "target-feature=+crt-static"]
```

## Build from source

Source builds use a repository checkout with the pinned NaiveProxy submodule.
Install Bash, Python 3, Ninja, and the target platform SDK. On Windows, the
build uses Bash from Git for Windows. To select a different Bash executable,
set `CHEESE_CRONET_BASH` to its absolute path.

```sh
git submodule update --init --checkout third_party/naiveproxy
cargo build --locked --workspace --no-default-features
```

The build calls NaiveProxy's `get-clang.sh` and builds `cronet_static` with GN
and Ninja. Set `CHEESE_CRONET_SCCACHE=1` with `sccache` on `PATH` to reuse C
and C++ compilation results.

A consuming project can use the initialized checkout as a path dependency.

```toml
[dependencies]
cheese-naive = { path = "../cheese-cronet/crates/cheese-naive", default-features = false }
```

Cargo features are additive. A dependency that enables `download-binaries`
for the same `cheese-cronet-sys` package selects the released library.

## Chromium net sessions

Enable the `chromium-net` feature of `cheese-cronet` for `quic::Session`.
Ordinary Cronet and Naive clients can still use the legacy native release.
The new interface needs ABI 1. The pinned `v154.0.8037.49-3` archive predates it.
A source checkout with the pinned submodule can export a development bundle.

```sh
export CHEESE_CRONET_LIB_DIR="$PWD/target/net-bundle"
CHEESE_CRONET_EXPORT_DIR="$CHEESE_CRONET_LIB_DIR" cargo check --locked -p cheese-cronet-sys --no-default-features
cargo test --locked --workspace --features cheese-cronet/chromium-net
```

Keep `link-info.json` with both static libraries, `cronet_static` and
`cheese_quic`. The build checks the target, Chromium revision and version,
and `quic_abi`. The adapter reuses the compiler flags of the same GN build.
A consumer of this bundle needs no Chromium headers or local C++ compilation.
The ABI 1 cache uses an extra `quic-abi-1` directory under the native tag
to keep legacy caches intact.

A session takes ownership of a bound UDP socket. Its mandatory certificate
callback receives the leaf followed by the intermediate certificates. The
caller validates the expected name and trust policy. After one HTTP/3 POST,
check the status before opening raw streams or using QUIC datagrams.
Dropping an unfinished stream cancels it. Abort the session on carrier loss.

## Test and publish

`cargo test --locked --workspace` uses the released library by default and
exercises the HTTP/2 and HTTP/3 tunnel tests. To test a locally unpacked
bundle, set `CHEESE_CRONET_LIB_DIR` before running the command.

Run **Build static Cronet** manually to check and collect CI artifacts. A Git
tag matching `crates/cheese-cronet-sys/release-tag.txt` publishes the static
libraries and corresponding source to GitHub Releases.

Register `mizu3ki/cheese-cronet` and `publish-crates.yml` as a GitHub Trusted
Publisher in the crates.io settings for each crate. Leave the environment field
blank to match the publish job.

Update the crate version and any corresponding workspace dependency versions,
then push a `rust-v<version>` tag. The **Publish Rust crates**
workflow tests a fresh build with the default features using the GitHub Release
pinned in `crates/cheese-cronet-sys/release-tag.txt`. After the tests pass,
the workflow exchanges its GitHub OIDC identity for a short-lived crates.io
token and publishes the workspace crates. Keep the pinned release when the
existing static libraries still work with the updated crates.

When an update needs new static libraries, publish the pinned GitHub Release
before pushing the Rust tag. If crate publication is interrupted, rerun the
failed job to publish any remaining versions.
