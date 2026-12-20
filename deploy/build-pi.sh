#!/bin/sh
# Korskompilera för Raspberry Pi (aarch64, statisk musl).
#   brew install zig && cargo install --locked cargo-zigbuild   (en gång)
#   rustup target add aarch64-unknown-linux-musl                (en gång)
set -eu
cd "$(dirname "$0")/.."
TARGET=aarch64-unknown-linux-musl
cargo zigbuild --release --target "$TARGET"
mkdir -p deploy/pi
cp "target/$TARGET/release/fyrklang" deploy/pi/
echo deploy/pi/fyrklang
