#!/bin/sh
# Writes the licenses of the third-party code inside the release binary:
# Rust crates (cargo-about, see about.toml) and the syntax definitions
# bundled for code highlighting. Usage: third-party-licenses.sh BINARY OUT
# Needs cargo-about: cargo install cargo-about --locked --features cli
set -eu
cd "$(dirname "$0")/.."
binary=$1
out=$2
if ! cargo about --version > /dev/null 2>&1; then
    if [ -n "${CI:-}" ]; then
        echo "cargo-about is missing" >&2
        exit 1
    fi
    echo "warning: cargo-about is missing, $out is not written" >&2
    echo "         cargo install cargo-about --locked --features cli" >&2
    exit 0
fi
cargo about generate --locked --fail about.hbs -o "$out"
{
    printf '\n================================================================================\n'
    printf 'Syntax definitions for code highlighting (two-face, from bat)\n\n'
    "$binary" --syntax-licenses
} >> "$out"
