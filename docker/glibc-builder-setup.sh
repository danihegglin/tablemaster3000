#!/usr/bin/env bash
# Installs the build dependencies for TableMaster inside an Ubuntu 18.04
# container (glibc 2.27). Building here guarantees the binary only needs
# glibc <= 2.27 symbols, which satisfies the "glibc 2.30 or lower" requirement.
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends \
    build-essential pkg-config cmake git curl ca-certificates binutils \
    libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev \
    libwayland-dev libfontconfig1-dev libfreetype6-dev
rm -rf /var/lib/apt/lists/*
