#!/bin/sh
# Builds SoundDeck.app, signs it for this Mac only, and installs it to ~/Applications.
set -e
cd "$(dirname "$0")"
cargo build --release

APP="target/SoundDeck.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp assets/SoundDeck.icns assets/menu-icon.png assets/menu-icon@2x.png "$APP/Contents/Resources/"
cp target/release/sounddeck "$APP/Contents/MacOS/SoundDeck"
cp Info.plist "$APP/Contents/Info.plist"
codesign --force --sign - "$APP"

mkdir -p "$HOME/Applications"
pkill -x SoundDeck || true
rm -rf "$HOME/Applications/SoundDeck.app"
cp -R "$APP" "$HOME/Applications/"
# Start at login, like SoundSource. Remove ~/Library/LaunchAgents/dev.local.sounddeck.plist to stop.
AGENT="$HOME/Library/LaunchAgents/dev.local.sounddeck.plist"
mkdir -p "$HOME/Library/LaunchAgents"
cat > "$AGENT" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key>
	<string>dev.local.sounddeck</string>
	<key>ProgramArguments</key>
	<array>
		<string>/usr/bin/open</string>
		<string>-a</string>
		<string>$HOME/Applications/SoundDeck.app</string>
	</array>
	<key>RunAtLoad</key>
	<true/>
</dict>
</plist>
PLIST
open "$HOME/Applications/SoundDeck.app"
echo "Installed to ~/Applications/SoundDeck.app"
