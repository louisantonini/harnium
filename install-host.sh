#!/bin/sh
set -eu
umask 077
cd "$(dirname "$0")"
case "${1:-}" in
    ""|--no-service) ;;
    *) echo 'Usage: ./install-host.sh [--no-service]' >&2; exit 2 ;;
esac
cargo build --manifest-path Cargo.toml --release --locked --bin harnctl
cargo build --manifest-path host/Cargo.toml --release --locked
stage=$(mktemp -d "${TMPDIR:-/tmp}/harnium.XXXXXXXX")
trap 'rm -r "$stage"' EXIT
install -m 700 "${CARGO_TARGET_DIR:-target}/release/harnctl" "$stage/harnctl"
install -m 700 "${CARGO_TARGET_DIR:-host/target}/release/harnium-host" "$stage/harnium-host"
"$stage/harnium-host" install "$@"
