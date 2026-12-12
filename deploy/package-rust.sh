#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-musl
binary="$1"
[[ -x $binary ]]
file "$binary" | grep -Eq 'x86-64.*(static-pie linked|statically linked)'
out="$PWD/dist"
mkdir -p "$out"
stage=$(mktemp -d)
trap 'rm -rf -- "$stage"' EXIT
# Static UI, installer translations and SQL are compiled in. Never archive a working directory.
install -m755 "$binary" "$stage/yadrenovpn"
install -m755 install.sh "$stage/"
install -m644 rust-config.example.json RUST.md "$stage/"
artifact="yadrenovpn-$target.tar.gz"
tar --sort=name --owner=0 --group=0 --numeric-owner -C "$stage" -czf "$out/$artifact" yadrenovpn install.sh rust-config.example.json RUST.md
cd "$out"
sha256sum "$artifact" > "$artifact.sha256"
sha256sum -c "$artifact.sha256"
