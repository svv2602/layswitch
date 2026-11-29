#!/usr/bin/env bash
# Builds layswitch and installs it on macOS: an app bundle in ~/Applications
# plus a LaunchAgent that starts it at login. No sudo needed.
#
# CODESIGN_IDENTITY="name of a code signing certificate" ./install-macos.sh
# signs with that certificate, so the Accessibility permission survives updates.
# Without it the bundle is signed ad hoc and the permission is asked again after every install.
set -euo pipefail
cd "$(dirname "$0")"

ID=com.github.svv2602.layswitch
APP="$HOME/Applications/layswitch.app"
AGENT="$HOME/Library/LaunchAgents/$ID.plist"
LOG="$HOME/Library/Logs/layswitch.log"
DOMAIN="gui/$(id -u)"
IDENTITY="${CODESIGN_IDENTITY:--}"

export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release

launchctl bootout "$DOMAIN/$ID" 2>/dev/null || true

mkdir -p "$APP/Contents/MacOS" "$(dirname "$AGENT")" "$(dirname "$LOG")" "$HOME/.config/layswitch"
cp target/release/layswitch "$APP/Contents/MacOS/layswitch"
cp dist/macos/Info.plist "$APP/Contents/Info.plist"
codesign --force --sign "$IDENTITY" --identifier "$ID" "$APP"
if [ "$IDENTITY" = "-" ]; then
    # An ad hoc signature changes with every build, and a permission granted to the old one
    # would show as enabled in System Settings while not working. Start from a clean slate.
    tccutil reset Accessibility "$ID" >/dev/null 2>&1 || true
fi

[ -f "$HOME/.config/layswitch/config.toml" ] || cp dist/macos/config.toml "$HOME/.config/layswitch/config.toml"
sed -e "s|@APP@|$APP|g" -e "s|@LOG@|$LOG|g" "dist/macos/$ID.plist" > "$AGENT"
launchctl bootstrap "$DOMAIN" "$AGENT"

cat <<MSG
layswitch is installed and running (keyboard icon in the menu bar).
Allow it in System Settings → Privacy & Security → Accessibility; it starts working within a few seconds.
Log:     tail -f "$LOG"
Restart: launchctl kickstart -k $DOMAIN/$ID
Remove:  launchctl bootout $DOMAIN/$ID; rm -rf "$APP" "$AGENT"
MSG
