#!/usr/bin/env bash
# Run the pinned host-side Rust Anything CLI from any working directory.
set -euo pipefail

root=$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)
version=5.1.0

case "$(uname -s):$(uname -m)" in
    Darwin:arm64)
        platform=aarch64-apple-darwin
        checksum=16e4d336e1389c18c0285eeeb0f417e8479094bf9e314d981b5f5037168d6f8e
        ;;
    Darwin:x86_64)
        platform=x86_64-apple-darwin
        checksum=57655e4bed7db0a1524433186343ee0c161f495f251fabf9120f9d0393bf2358
        ;;
    Linux:aarch64)
        platform=aarch64-unknown-linux-gnu
        checksum=a96aabc7db183fe5bb3c7601d004a3586cdab460bc11ec6ac9f6d2d680740df3
        ;;
    Linux:x86_64)
        platform=x86_64-unknown-linux-gnu
        checksum=4da065607c7f4b9e7783f5440261a0f2ddf1dd2c6efb607acb48dd000991f911
        ;;
    *)
        echo "Rust Anything is available here for macOS and glibc Linux on arm64 or x86-64." >&2
        exit 1
        ;;
esac

cache="$root/target/host-tools/rust-anything/$version/$platform"
binary="$cache/rust-anything"
if [[ ! -x "$binary" ]]; then
    mkdir -p "$cache"
    staging=$(mktemp -d "$cache/install.XXXXXX")
    trap 'rm -rf "$staging"' EXIT

    archive="rust-anything-v$version-$platform.tar.gz"
    url="https://github.com/erkamyaman/rust-anything/releases/download/v$version/$archive"
    echo "Downloading Rust Anything v$version for $platform" >&2
    curl --fail --silent --show-error --location --retry 2 \
        --proto '=https' --proto-redir '=https' --output "$staging/$archive" "$url"
    (
        cd "$staging"
        if command -v sha256sum >/dev/null; then
            printf '%s  %s\n' "$checksum" "$archive" | sha256sum -c - >&2
        else
            printf '%s  %s\n' "$checksum" "$archive" | shasum -a 256 -c - >&2
        fi
    )
    tar -xOzf "$staging/$archive" "rust-anything-v$version-$platform/rust-anything" \
        > "$staging/rust-anything"
    chmod 755 "$staging/rust-anything"
    mv -f "$staging/rust-anything" "$binary"
    rm -rf "$staging"
    trap - EXIT
fi

exec "$binary" "$@"
