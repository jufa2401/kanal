#!/usr/bin/env bash
# Builds the Linux distribution release in a Debian 12 container and packs it (package-linux.sh): run on a Linux
# machine with Docker, from desktop/:
#   KANAL_DR_CLIENT_ID=… scripts/build-linux-release.sh   -> dist/kanal-<version>-linux-x86_64.tar.gz and its .sha256
# Why a container: a binary links the glibc symbol versions of the machine it is built on (a rolling distribution's
# glibc 2.44 makes `cosh`, `sinh`, … need 2.44, which nothing else has yet). Debian 12 has glibc 2.36 and GStreamer
# 1.22, the first with hlsdemux2, so the binary runs on Ubuntu 24.04, Debian 12 and newer, Fedora and Arch.
# Settings: KANAL_DR_CLIENT_ID (compiled in; without it the build works logged out), KANAL_COMMIT (the commit for
# SOURCE.txt when this is not a git checkout), KANAL_RELEASE_TARGET (the cargo target dir, default
# target/release-bookworm; kept for the next build, with the registry in the Docker volume kanal-cargo-registry).
set -euo pipefail
cd "$(dirname "$0")/.."
repo="$(cd .. && pwd)"
target="${KANAL_RELEASE_TARGET:-$PWD/target/release-bookworm}"
mkdir -p "$target"
commit="${KANAL_COMMIT:-$(git -C "$repo" rev-parse HEAD 2>/dev/null || true)}"
[ -n "${KANAL_DR_CLIENT_ID:-}" ] || echo "build-linux-release: KANAL_DR_CLIENT_ID is not set: the build works logged out" >&2
docker run --rm \
  -v "$repo":/src -v "$target":/target -v kanal-cargo-registry:/usr/local/cargo/registry \
  -e KANAL_DR_CLIENT_ID -e KANAL_COMMIT="$commit" -e CARGO_TARGET_DIR=/target \
  -e HOST_IDS="$(id -u):$(id -g)" \
  -w /src/desktop rust:1-bookworm bash -euo pipefail -c '
    apt-get update -qq
    apt-get install -y -qq --no-install-recommends pkg-config cmake clang binutils \
      libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev libgstreamer-plugins-bad1.0-dev \
      libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libvulkan-dev libfontconfig-dev libfreetype-dev \
      libx11-xcb-dev libxcb1-dev libssl-dev >/dev/null
    trap "chown -R \"\$HOST_IDS\" /target dist 2>/dev/null || true" EXIT
    cargo build --release --locked --no-default-features --features h264-cisco
    scripts/package-linux.sh /target/release/kanal'
