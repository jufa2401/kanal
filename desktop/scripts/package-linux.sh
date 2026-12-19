#!/usr/bin/env bash
# Packs the Linux distribution build for a GitHub release: run on the Linux machine from desktop/ after
#   cargo build --release --no-default-features --features h264-cisco   (KANAL_DR_CLIENT_ID set: the login works)
#   scripts/package-linux.sh [path/to/kanal]   -> dist/kanal-<version>-linux-<arch>.tar.gz and its .sha256
# The tarball holds kanal, icons/, install.sh (install-linux.sh, which reads app.env in place of the sources), app.env,
# LICENSE, THIRD-PARTY-NOTICES.txt (the distribution build's: Cisco's OpenH264 licence) and SOURCE.txt. Set
# KANAL_COMMIT when the sources here are not a git checkout (a mirror), so SOURCE.txt names the commit.
set -euo pipefail
cd "$(dirname "$0")/.."
BIN=${1:-${CARGO_TARGET_DIR:-target}/release/kanal}
[ -x "$BIN" ] || { echo "package-linux: no binary at $BIN" >&2; exit 1; }
# Only the distribution build may be handed to others (native/docs/h264-variants.md)
grep -aq "kanal-h264=cisco" "$BIN" ||
  { echo "package-linux: $BIN is not the distribution build (--no-default-features --features h264-cisco)" >&2; exit 1; }
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
name="kanal-$version-linux-$(uname -m)"
out="dist/$name"
rm -rf "$out" "dist/$name.tar.gz" "dist/$name.tar.gz.sha256"
mkdir -p "$out/icons"
install -m755 "$BIN" "$out/kanal"
cp icons/*x*.png "$out/icons/"
install -m755 scripts/install-linux.sh "$out/install.sh"
{
  printf 'APP_ID=%q\n' "$(sed -n 's/^pub const APP_ID: &str = "\(.*\)";/\1/p' src/main.rs)"
  printf 'NAME=%q\n' "$(sed -n 's/^product-name = "\(.*\)"/\1/p' Cargo.toml | head -1)"
  printf 'COMMENT=%q\n' "$(sed -n '/^\[package.metadata.packager\]/,/^\[/s/^description = "\(.*\)"/\1/p' Cargo.toml | head -1)"
} >"$out/app.env"
cp ../LICENSE "$out/LICENSE"
cp ../THIRD-PARTY-NOTICES-desktop-dist.txt "$out/THIRD-PARTY-NOTICES.txt"
commit=${KANAL_COMMIT:-$(git rev-parse HEAD 2>/dev/null || true)}
src="https://github.com/jufa2401/kanal"
[[ "$commit" =~ ^[0-9a-f]{12,40}$ ]] && src="$src/tree/$commit"
printf "Kanal %s is free software under the GNU General Public License, version 3 only (LICENSE).\nIts corresponding source code, build instructions in README.md: %s\nBuild: distribution (cargo feature h264-cisco): the scrub preview uses Cisco's OpenH264 library, downloaded from Cisco when the user switches it on\nThird-party notices: THIRD-PARTY-NOTICES.txt\n" \
  "$version" "$src" >"$out/SOURCE.txt"
tar -C dist -czf "dist/$name.tar.gz" "$name"
(cd dist && sha256sum "$name.tar.gz" >"$name.tar.gz.sha256")
# The newest glibc symbol the binary needs: older distributions cannot run it
glibc=$(objdump -T "$BIN" 2>/dev/null | grep -o 'GLIBC_[0-9.]*' | sort -uV | tail -1 || true)
echo "packaged dist/$name.tar.gz (needs ${glibc:-glibc ?}): $(cut -d' ' -f1 "dist/$name.tar.gz.sha256")"
