#!/opt/homebrew/bin/bash
# Optional helper: builds the desktop app (release only) on another machine over ssh and copies the binary back, for
# a development machine without the memory for a GPUI build. Building in desktop/ directly (`cargo build --release`)
# is the plain way; this script only mirrors the sources and runs the same cargo command elsewhere.
#
#   desktop/scripts/remote-build.sh           # mirror the sources, cargo build --release, copy the binary back
#   desktop/scripts/remote-build.sh test      # mirror the sources, cargo test --release (nothing copied)
#   desktop/scripts/remote-build.sh both      # test, then build and copy
#   desktop/scripts/remote-build.sh clippy    # mirror the sources, cargo clippy --all-targets (nothing copied; the repo wants it clean)
#   desktop/scripts/remote-build.sh [mode] --dist   # the distribution build: Cisco's OpenH264 downloaded at run time
#                                                   # (--no-default-features --features h264-cisco) instead of
#                                                   # OpenH264 compiled in (native/docs/h264-variants.md); then
#                                                   # scripts/bundle.sh --dist
#
# Settings (environment, or a personal kanal-local.env next to the checkout, never committed; another file with
# KANAL_LOCAL_ENV=path):
#   KANAL_BUILD_HOST     the ssh host to build on (required; a Mac of the same OS and architecture, Rust in ~/.cargo/bin)
#   KANAL_BUILD_DIR      the directory there (default kanal-build; one per worktree when several builds run at once)
#   KANAL_MIN_FREE_GB    refuse to build with less free disk there (default 6)
#   KANAL_BUILD_JOBS     cargo jobs there (default 6)
#   KANAL_DR_CLIENT_ID   DR's login client id, compiled in (optional; without it the build works logged out)
#
# Steps: 1. rsync desktop/ and native/ (sources only: no target, .git, dist) to $KANAL_BUILD_HOST:~/$DIR/,
# so ../native/core resolves as in the repo; 2. refuse to build when the host has less than $KANAL_MIN_FREE_GB
# free; 3. build there under nice; 4. scp target/release/kanal back to desktop/target/release/ here (and
# Cargo.lock, which the build may have updated).
# Nothing is launched on the build host. Its ~/$DIR/desktop/target is kept for incremental builds.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop_dir="$(cd "$script_dir/.." && pwd)"
repo_dir="$(cd "$desktop_dir/.." && pwd)"

local_env="${KANAL_LOCAL_ENV:-$repo_dir/../kanal-local.env}"
if [[ -f "$local_env" ]]; then
    # shellcheck source=/dev/null
    source "$local_env"
fi

HOST="${KANAL_BUILD_HOST:-}"
MIN_FREE_GB="${KANAL_MIN_FREE_GB:-6}"
JOBS="${KANAL_BUILD_JOBS:-6}"
DIR="${KANAL_BUILD_DIR:-kanal-build}"
MODE=build
FEATURES=""
for arg in "$@"; do
    case "$arg" in
        build | test | both | clippy) MODE="$arg" ;;
        --dist) FEATURES=" --no-default-features --features h264-cisco" ;;
        *)
            echo "usage: $0 [build|test|both|clippy] [--dist]" >&2
            exit 2
            ;;
    esac
done
if [[ -z "$HOST" ]]; then
    echo "remote-build: set KANAL_BUILD_HOST to the ssh host to build on (or build here: cd desktop && cargo build --release)" >&2
    exit 2
fi

echo "remote-build: mirroring sources to $HOST:~/$DIR/"
ssh -o BatchMode=yes "$HOST" "mkdir -p ~/$DIR"
rsync -a --delete --exclude target --exclude .git --exclude dist \
    "$repo_dir/desktop" "$repo_dir/native" "$HOST:$DIR/"

free_gb="$(ssh -o BatchMode=yes "$HOST" "df -g /System/Volumes/Data | awk 'NR==2{print \$4}'")"
echo "remote-build: $HOST has ${free_gb} GB free"
if ((free_gb < MIN_FREE_GB)); then
    echo "remote-build: under ${MIN_FREE_GB} GB free on $HOST, not building" >&2
    exit 1
fi

# The commit the binary is built from (the sources are mirrored without .git): the Om page names it, as the GPL-3.0
# source the binary corresponds to
commit="$(git -C "$repo_dir" rev-parse --short=12 HEAD 2>/dev/null || true)"
if [[ -n "$commit" && -n "$(git -C "$repo_dir" status --porcelain --untracked-files=no 2>/dev/null)" ]]; then
    commit="$commit-dirty"
fi

remote() {
    # $1: the cargo subcommand line (release only)
    ssh -o BatchMode=yes "$HOST" \
        "cd ~/$DIR/desktop && PATH=\$HOME/.cargo/bin:\$PATH KANAL_COMMIT=$commit KANAL_DR_CLIENT_ID=${KANAL_DR_CLIENT_ID:-} CARGO_BUILD_JOBS=$JOBS nice -n 10 cargo $1"
}

if [[ "$MODE" == clippy ]]; then
    echo "remote-build: cargo clippy --all-targets$FEATURES"
    remote "clippy --all-targets$FEATURES"
fi

if [[ "$MODE" == test || "$MODE" == both ]]; then
    echo "remote-build: cargo test --release$FEATURES"
    remote "test --release$FEATURES"
fi

if [[ "$MODE" == build || "$MODE" == both ]]; then
    echo "remote-build: cargo build --release$FEATURES"
    remote "build --release$FEATURES"
    mkdir -p "$desktop_dir/target/release"
    scp -q "$HOST:$DIR/desktop/target/release/kanal" "$desktop_dir/target/release/kanal"
    # Cargo may have resolved new dependencies there: the lock file comes back with the binary
    scp -q "$HOST:$DIR/desktop/Cargo.lock" "$desktop_dir/Cargo.lock"
    echo "remote-build: $desktop_dir/target/release/kanal"
fi
