#!/usr/bin/env bash
set -euo pipefail

sudo apt-get update
sudo apt-get install -y ninja-build zstd pkg-config

case "$TARGET_OS" in
    linux|openwrt|android)
        cd third_party/naiveproxy/src/build/linux/sysroot_scripts
        rm -f keyring.gpg
        GPG_TTY=/dev/null ./generate_keyring.sh
        ;;
esac
