#!/usr/bin/env bash
set -euo pipefail

# Keep commands that produce the cached native bundle in this hashed recipe.
case "${1:-}" in
    checkout-source)
        git submodule update --init --checkout --depth 1 third_party/naiveproxy
        ;;
    install-rust)
        rustup toolchain install stable --profile minimal --no-self-update
        ;;
    prepare)
        exec bash ".github/scripts/cronet-prepare-$RUNNER_OS.sh"
        ;;
    build)
        export CHEESE_CRONET_BUILD_TARGET="$TARGET_TRIPLE"
        export CHEESE_CRONET_EXPORT_DIR="$GITHUB_WORKSPACE/bundle"
        exec cargo +stable check --locked -p cheese-cronet-sys --no-default-features
        ;;
    *)
        echo "Usage: $0 {checkout-source|install-rust|prepare|build}" >&2
        exit 2
        ;;
esac
