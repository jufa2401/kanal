#!/opt/homebrew/bin/bash
# Packs the release binary as "Kanal.app" with cargo-packager (config: [package.metadata.packager] in
# desktop/Cargo.toml), signs it, and zips it to desktop/dist/Kanal-macos.zip.
#
#   desktop/scripts/bundle.sh          # a local build: OpenH264 compiled in (h264-source) -> dist/Kanal-macos.zip
#   desktop/scripts/bundle.sh --dist   # a distribution build (remote-build.sh --dist: h264-cisco): Cisco's OpenH264
#                                      # downloaded by the user at run time, its notices, and the entitlement that
#                                      # lets the hardened runtime load Cisco's library -> dist/Kanal-macos-dist.zip
#                                      # (native/docs/h264-variants.md)
#
# Needs: the binary in desktop/target/release/kanal (cargo build --release, or scripts/remote-build.sh), the
# cargo-packager CLI (`cargo install cargo-packager --locked`; it compiles nothing here) and bun (the licence check).
#
# Signing (environment, or a personal kanal-local.env next to the checkout, never committed; another file with
# KANAL_LOCAL_ENV=path):
#   KANAL_SIGNING_IDENTITY   a code-signing identity (its SHA-1 or name), e.g. an Apple Development certificate. With
#                            a Team ID, a later build reads the Keychain item an earlier one made without a prompt.
#   KANAL_SIGNING_KEYCHAIN   the keychain file that holds it, if not on the search list (unlocked with the password
#                            in KANAL_SIGNING_KEYCHAIN_PASS_FILE, default keychain.pass next to it, and put on the
#                            search list only while signing). scripts/signing-setup.sh makes a self-signed one.
# Without an identity the app is signed ad hoc: it runs on the Mac that built it, but macOS asks for the login
# password when an update reads the Keychain item an earlier build made (DR's login is then entered again).
# The app is not notarised: a downloaded copy needs `xattr -dr com.apple.quarantine "Kanal.app"` (or right-click >
# Open) the first time.
# No dmg: cargo-packager's dmg step lays out its window with Finder (AppleScript), which opens windows.
set -euo pipefail

script_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
desktop_dir="$(cd "$script_dir/.." && pwd)"
repo_dir="$(cd "$desktop_dir/.." && pwd)"
binary="$desktop_dir/target/release/kanal"
app="$desktop_dir/dist/Kanal.app"
dist=0
variant=source
notices=desktop
zip="$desktop_dir/dist/Kanal-macos.zip"

local_env="${KANAL_LOCAL_ENV:-$repo_dir/../kanal-local.env}"
if [[ -f "$local_env" ]]; then
    # shellcheck source=/dev/null
    source "$local_env"
fi
identity="${KANAL_SIGNING_IDENTITY:-}"
kc="${KANAL_SIGNING_KEYCHAIN:-}"

export PATH="$HOME/.cargo/bin:$HOME/.rustup/toolchains/stable-aarch64-apple-darwin/bin:$PATH"

if [[ $# -eq 1 && "$1" == --dist ]]; then
    dist=1
    variant=cisco
    notices=desktop-dist
    zip="$desktop_dir/dist/Kanal-macos-dist.zip"
elif [[ $# -gt 0 ]]; then
    echo "bundle: usage: $0 [--dist]; it packs $binary" >&2
    exit 2
fi
if [[ ! -x "$binary" ]] || ! file "$binary" | grep -q 'Mach-O 64-bit executable arm64'; then
    echo "bundle: no macOS arm64 binary at $binary (build it first: cargo build --release, or scripts/remote-build.sh)" >&2
    exit 1
fi
# The binary's decoder must be the one this bundle is for (its startup banner's tag, core/src/h264.rs)
if ! grep -aq "kanal-h264=$variant" "$binary"; then
    have="$(grep -ao 'kanal-h264=[a-z]*' "$binary" | head -1)"
    echo "bundle: $binary is ${have:-of no known variant}, not kanal-h264=$variant (build it$([[ $dist == 1 ]] && echo ' with --no-default-features --features h264-cisco'))" >&2
    exit 1
fi
if ! command -v cargo-packager >/dev/null; then
    echo "bundle: no cargo-packager (cargo install cargo-packager --locked)" >&2
    exit 1
fi
if [[ -n "$kc" && ! -f "$kc" ]]; then
    echo "bundle: KANAL_SIGNING_KEYCHAIN $kc does not exist" >&2
    exit 1
fi

# The notices must list every crate of the binary (a changed Cargo.lock makes them stale); cargo tree only, nothing is compiled
export PATH="/opt/homebrew/bin:$PATH"
command -v bun >/dev/null || { echo "bundle: no bun (needed to check the licence notices)" >&2; exit 1; }
(cd "$desktop_dir/../native" && bun scripts/licenses.ts "$notices" --check) ||
    { echo "bundle: THIRD-PARTY-NOTICES-$notices.txt is stale: (cd native && bun scripts/licenses.ts $notices --write)" >&2; exit 1; }

# GPL-3.0 section 6: the bundle says where its corresponding source is. The commit is the checkout's, or KANAL_COMMIT's
# when the binary was built from another one (remote-build.sh names the commit in the Om page the same way)
commit="${KANAL_COMMIT:-$(git -C "$desktop_dir" rev-parse HEAD 2>/dev/null || true)}"
dirty=""
if [[ -z "${KANAL_COMMIT:-}" && -n "$commit" && -n "$(git -C "$desktop_dir" status --porcelain --untracked-files=no 2>/dev/null)" ]]; then
    dirty=" (the build had uncommitted changes)"
fi
src="https://github.com/jufa2401/kanal"
[[ "${commit%-dirty}" =~ ^[0-9a-f]{12,40}$ ]] && src="$src/tree/${commit%-dirty}"
version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$desktop_dir/Cargo.toml" | head -1)"
mkdir -p "$desktop_dir/target"
if [[ $dist == 1 ]]; then
    build_line="Build: distribution (cargo feature h264-cisco): the scrub preview uses Cisco's OpenH264 library, downloaded from Cisco when the user switches it on"
else
    build_line="Build: local (cargo feature h264-source, the default): OpenH264 compiled in from source, for personal use (Cisco's patent licence does not cover it)"
fi
printf "Kanal %s is free software under the GNU General Public License, version 3 only (LICENSE).\nIts corresponding source code, build instructions in README.md: %s%s\n%s\nThird-party notices: THIRD-PARTY-NOTICES.txt\n" \
    "$version" "$src" "$dirty" "$build_line" >"$desktop_dir/target/SOURCE.txt"

rm -rf "$app" "$zip"
(cd "$desktop_dir" && cargo packager --release --formats app)
if [[ $dist == 1 ]]; then
    # The distribution build's notices: Cisco's binary licence instead of the compiled-in OpenH264
    cp "$desktop_dir/../THIRD-PARTY-NOTICES-desktop-dist.txt" "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"
fi

# The signature (hardened runtime). A distribution build also gets the entitlement that lets the hardened runtime
# load Cisco's library (signed by Cisco, not by us): packaging/macos/dist.entitlements =
# com.apple.security.cs.disable-library-validation (no XML comments in it: codesign's parser refuses them)
sign=(codesign --force --options runtime)
if [[ $dist == 1 ]]; then
    sign+=(--entitlements "$desktop_dir/packaging/macos/dist.entitlements")
fi
if [[ -n "$identity" ]]; then
    if [[ -n "$kc" ]]; then
        # codesign finds the identity only in a keychain on the search list: that one is added while signing, then
        # the list is put back as it was (also when signing fails)
        mapfile -t search < <(security list-keychains -d user | sed -e 's/^ *"//' -e 's/"$//')
        restore() { security list-keychains -d user -s "${search[@]}"; }
        trap restore EXIT
        passfile="${KANAL_SIGNING_KEYCHAIN_PASS_FILE:-$(dirname "$kc")/keychain.pass}"
        if [[ -f "$passfile" ]]; then
            security unlock-keychain -p "$(cat "$passfile")" "$kc"
        fi
        security list-keychains -d user -s "${search[@]}" "$kc"
    fi
    "${sign[@]}" --timestamp -s "$identity" "$app"
    if [[ -n "$kc" ]]; then
        restore
        trap - EXIT
    fi
else
    echo "bundle: no KANAL_SIGNING_IDENTITY: signed ad hoc"
    "${sign[@]}" -s - "$app"
fi

codesign --verify --deep --strict "$app"
# Library validation is off in distribution builds only
if codesign -d --entitlements - "$app" 2>/dev/null | grep -q disable-library-validation; then
    [[ $dist == 1 ]] || { echo "bundle: a local build must not have disable-library-validation" >&2; exit 1; }
else
    [[ $dist == 0 ]] || { echo "bundle: the distribution build lacks disable-library-validation" >&2; exit 1; }
fi
# The GPL-3.0 text, the licence notices and the source statement must be in the bundle (cargo-packager `resources`)
for f in LICENSE THIRD-PARTY-NOTICES.txt SOURCE.txt; do
    test -s "$app/Contents/Resources/$f" || { echo "bundle: no $f in $app/Contents/Resources" >&2; exit 1; }
done
grep -q "GNU GENERAL PUBLIC LICENSE" "$app/Contents/Resources/LICENSE" || { echo "bundle: $app's LICENSE is not the GPL" >&2; exit 1; }
# Cisco's binary licence is in a distribution build's notices (its condition 4), and only there
if grep -q "OpenH264 Video Codec provided by Cisco Systems, Inc." "$app/Contents/Resources/THIRD-PARTY-NOTICES.txt"; then
    [[ $dist == 1 ]] || { echo "bundle: a local build's notices name Cisco's binary" >&2; exit 1; }
else
    [[ $dist == 0 ]] || { echo "bundle: the distribution build's notices lack Cisco's binary licence" >&2; exit 1; }
fi
codesign -d -r- "$app" 2>&1 | grep designated
ditto -c -k --norsrc --keepParent "$app" "$zip"
echo "bundle: $zip ($(du -h "$zip" | cut -f1), version $(defaults read "$app/Contents/Info.plist" CFBundleShortVersionString), decoder $variant)"
