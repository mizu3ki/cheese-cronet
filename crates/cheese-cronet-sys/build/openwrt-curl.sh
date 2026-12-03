#!/bin/sh

set -eu

case "${1-}" in
    https://downloads.openwrt.org/releases/*/targets/*/openwrt-*.tar.*)
        if [ "$#" -eq 1 ]; then
            url=$1
            archive=https://archive.openwrt.org/${url#https://downloads.openwrt.org/}
            file=$(mktemp)
            trap 'rm -f "$file"' EXIT
            if ! "$CHEESE_CRONET_REAL_CURL" --fail --location --retry 1 --output "$file" "$url"; then
                "$CHEESE_CRONET_REAL_CURL" --fail --location --retry 1 --output "$file" "$archive"
            fi
            cat "$file"
            exit
        fi
        ;;
esac

exec "$CHEESE_CRONET_REAL_CURL" "$@"
