#!/usr/bin/env bash
# Builds the release binary inside the glibc 2.27 container and verifies the
# highest GLIBC symbol version it needs.
#
#   scripts/build-linux.sh            # -> dist/tablemaster
#   MAX_GLIBC=2.30 scripts/build-linux.sh
#
# Needs Docker. The first run builds the image (a few minutes).
set -euo pipefail
cd "$(dirname "$0")/.."

IMAGE=${IMAGE:-tablemaster-glibc-builder}
MAX_GLIBC=${MAX_GLIBC:-2.30}

docker build -f docker/Dockerfile.glibc -t "$IMAGE" .
docker run --rm \
    -v "$PWD":/src \
    -v tablemaster-cargo-registry:/opt/cargo/registry \
    -e CARGO_TARGET_DIR=/src/target-glibc \
    "$IMAGE" cargo build --release --locked -p tablemaster

mkdir -p dist
cp target-glibc/release/tablemaster dist/tablemaster
scripts/check-glibc.sh dist/tablemaster "$MAX_GLIBC"
