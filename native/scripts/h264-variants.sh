#!/opt/homebrew/bin/bash
# Compile checks of the scrub preview's decoder variants (docs/h264-variants.md), on the host, no linking:
#
#   native/scripts/h264-variants.sh
#
# kanal-core with no decoder, with h264-source and with h264-cisco (with its tests each), the TV app with its
# default (h264-source) and as its distribution build (no decoder), and both decoders at once, which must fail with
# the compile_error! of core/src/h264.rs. The desktop app's variants build on the build Mac (scripts/remote-build.sh
# [--dist]): GPUI is built separately (it needs more memory).
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."
export PATH="$HOME/.cargo/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:/opt/homebrew/bin:$PATH"

check() {
    echo "h264-variants: cargo check $*"
    cargo check -q "$@"
}

check -p kanal-core --tests --no-default-features --features hlsproxy,thumbs
check -p kanal-core --tests --no-default-features --features hlsproxy,h264-source
check -p kanal-core --tests --no-default-features --features h264-cisco
check -p kanal-tv --tests
check -p kanal-tv --tests --no-default-features --features sdl3

echo "h264-variants: both decoders must not build"
if out="$(cargo check -q -p kanal-core --features h264-source,h264-cisco 2>&1)"; then
    echo "h264-variants: h264-source and h264-cisco built together" >&2
    exit 1
fi
grep -q "exclude each other" <<<"$out" || { echo "$out" >&2; exit 1; }
echo "h264-variants: ok"
