#!/usr/bin/env bash
# Installs a built Linux release for the current user (no root): run on the Linux machine from desktop/, or as
# install.sh from an unpacked release tarball (scripts/package-linux.sh: the binary, icons/ and app.env beside it).
#   scripts/install-linux.sh [path/to/kanal]   (default: $CARGO_TARGET_DIR or target, release/kanal; in a tarball ./kanal)
# - binary            ~/.local/bin/kanal
# - launcher          ~/.local/share/applications/<APP_ID>.desktop
# - icons             ~/.local/share/icons/hicolor/<N>x<N>/apps/<APP_ID>.png (every size in icons/)
# The app id is read from src/main.rs (`pub const APP_ID`): it is the Wayland app_id GPUI sets, and GNOME matches the
# window to its launcher (and icon) by the .desktop file's basename / StartupWMClass, so all three must agree.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
if [ -f "$here/app.env" ]; then
  # A release tarball: APP_ID, NAME and COMMENT were written by package-linux.sh
  cd "$here"
  # shellcheck source=/dev/null
  . ./app.env
  BIN=${1:-./kanal}
else
  cd "$here/.."
  APP_ID=$(sed -n 's/^pub const APP_ID: &str = "\(.*\)";/\1/p' src/main.rs)
  BIN=${1:-${CARGO_TARGET_DIR:-target}/release/kanal}
  NAME=$(sed -n 's/^product-name = "\(.*\)"/\1/p' Cargo.toml | head -1)
  COMMENT=$(sed -n '/^\[package.metadata.packager\]/,/^\[/s/^description = "\(.*\)"/\1/p' Cargo.toml | head -1)
fi
[ -n "$APP_ID" ] || { echo "APP_ID not found in src/main.rs" >&2; exit 1; }
[ -x "$BIN" ] || { echo "no binary at $BIN (cargo build --release first)" >&2; exit 1; }
DATA=${XDG_DATA_HOME:-$HOME/.local/share}

install -Dm755 "$BIN" "$HOME/.local/bin/kanal"
for png in icons/*x*.png; do
  size=$(basename "$png" .png)
  install -Dm644 "$png" "$DATA/icons/hicolor/$size/apps/$APP_ID.png"
done
install -d "$DATA/applications"
cat > "$DATA/applications/$APP_ID.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=$NAME
Comment=$COMMENT
Exec=$HOME/.local/bin/kanal
Icon=$APP_ID
Categories=AudioVideo;Video;Player;TV;
Keywords=DR;DRTV;TV;tv;live;
Terminal=false
StartupNotify=true
StartupWMClass=$APP_ID
EOF
# Other apps' files in the user's hicolor dir can make the cache invalid: GTK then scans the dirs itself
gtk-update-icon-cache -f -t "$DATA/icons/hicolor" 2>/dev/null || echo "icon cache not updated (non-fatal)"
update-desktop-database "$DATA/applications" 2>/dev/null || true
command -v desktop-file-validate >/dev/null && desktop-file-validate "$DATA/applications/$APP_ID.desktop" || true
echo "installed $APP_ID: $HOME/.local/bin/kanal, $DATA/applications/$APP_ID.desktop, icons $(ls icons/*x*.png | wc -l) sizes"
