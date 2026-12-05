#!/opt/homebrew/bin/bash
# Optional: makes a stable self-signed code-signing identity "Kanal Local Signing" once, in its own keychain file
# (not the login keychain), for scripts/bundle.sh when no Apple Development certificate is at hand. Every build then
# has the same designated requirement (identifier + this certificate), which macOS's permission checks key on; an
# ad-hoc signature changes with every build. Not enough for Keychain items without a dialog after an update: with no
# Team ID an item's partition list holds the build's cdhash (see src/secrets.rs).
#
#   desktop/scripts/signing-setup.sh          # create it (does nothing when it exists), print the settings for bundle.sh
#   desktop/scripts/signing-setup.sh --check  # say whether it exists and is usable
#
# Where: $KANAL_SIGNING_KEYCHAIN (default ~/.kanal-signing/kanal-signing.keychain-db; its directory mode 700), with
#   keychain.pass next to it: the keychain's random password (mode 600; never printed)
# The certificate is self-signed (CN "Kanal Local Signing", code signing only, 10 years). It is not trusted
# system-wide and does not need to be: codesign signs with it. Gatekeeper still treats the app as unnotarised.
# Nothing here asks for a password in a window: the private key's partition list lets codesign use it.
set -euo pipefail

NAME="Kanal Local Signing"
kc="${KANAL_SIGNING_KEYCHAIN:-$HOME/.kanal-signing/kanal-signing.keychain-db}"
dir="$(dirname "$kc")"
passfile="${KANAL_SIGNING_KEYCHAIN_PASS_FILE:-$dir/keychain.pass}"

usable() {
    [[ -f "$kc" && -f "$passfile" ]] || return 1
    security unlock-keychain -p "$(cat "$passfile")" "$kc" 2>/dev/null || return 1
    security find-certificate -c "$NAME" "$kc" >/dev/null 2>&1
}

settings() {
    local sha1
    sha1="$(security find-certificate -c "$NAME" -Z "$kc" | awk '/SHA-1/{print $3}')"
    echo "signing: \"$NAME\" (certificate SHA-1 $sha1) in $kc; for scripts/bundle.sh (e.g. in kanal-local.env):"
    echo "  export KANAL_SIGNING_IDENTITY=$sha1"
    echo "  export KANAL_SIGNING_KEYCHAIN=$kc"
}

if [[ "${1:-}" == --check ]]; then
    if usable; then
        settings
        exit 0
    fi
    echo "signing: no usable \"$NAME\" in $kc (run $0)" >&2
    exit 1
fi

if usable; then
    settings
    exit 0
fi
if [[ -e "$kc" ]]; then
    echo "signing: $kc exists but is not usable; move it away first" >&2
    exit 1
fi

umask 077
mkdir -p "$dir"
chmod 700 "$dir"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT

# Random passwords: the keychain's (kept), the PKCS#12 transport's (thrown away)
/usr/bin/openssl rand -base64 32 | tr -d '\n' >"$passfile"
chmod 600 "$passfile"
p12pass="$(/usr/bin/openssl rand -hex 24)"

cat >"$work/req.cnf" <<EOF
[req]
distinguished_name = dn
x509_extensions = ext
prompt = no
[dn]
CN = $NAME
[ext]
basicConstraints = critical, CA:false
keyUsage = critical, digitalSignature
extendedKeyUsage = critical, codeSigning
subjectKeyIdentifier = hash
EOF
# LibreSSL (/usr/bin/openssl): its PKCS#12 encryption is the one `security import` reads
/usr/bin/openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -config "$work/req.cnf" \
    -keyout "$work/key.pem" -out "$work/cert.pem" 2>/dev/null
/usr/bin/openssl pkcs12 -export -name "$NAME" -inkey "$work/key.pem" -in "$work/cert.pem" \
    -out "$work/id.p12" -passout "pass:$p12pass"

# create-keychain adds the new keychain to the user's search list: put the old list back afterwards (the
# packaging script adds it only while it signs)
mapfile -t search < <(security list-keychains -d user | sed -e 's/^ *"//' -e 's/"$//')
security create-keychain -p "$(cat "$passfile")" "$kc"
security list-keychains -d user -s "${search[@]}"
# No auto-lock timeout; the packaging script unlocks it before signing anyway
security set-keychain-settings "$kc"
security unlock-keychain -p "$(cat "$passfile")" "$kc"
security import "$work/id.p12" -k "$kc" -P "$p12pass" -T /usr/bin/codesign >/dev/null
# Lets codesign (an Apple tool) use the private key without a dialog
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$(cat "$passfile")" "$kc" >/dev/null
chmod 600 "$kc"

settings
