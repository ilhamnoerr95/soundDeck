# SoundDeck

SoundDeck is a menu bar app for macOS that sets the volume and output device of each app separately. Turn Spotify down while a call stays loud, mute one browser, or send music to headphones while everything else plays through the speakers.

Created by ilhamnrachman.

## What it does

- Lists the apps that are playing sound right now.
- A volume slider (0 to 100%) and a mute switch for each app.
- A separate output device for each app, or "Same as system".
- A picker for the system output device.

An app is only routed through SoundDeck after you change one of its settings. Set it back to 100%, unmuted and "Same as system", and it plays normally again.

## Requirements

- macOS 14.2 or later (it uses Core Audio process taps, so no audio driver is installed).
- Rust, to build it.

## Install

```sh
./install.sh
```

This builds the app, signs it for this Mac only, copies it to `~/Applications/SoundDeck.app`, starts it, and adds a login item at `~/Library/LaunchAgents/dev.local.sounddeck.plist`. Delete that file if you do not want SoundDeck to start at login.

The first time you change an app's volume, macOS asks for permission to record audio. SoundDeck needs it to read the app's sound before it changes the volume. If you said no, open System Settings > Privacy & Security > Screen & System Audio Recording and turn SoundDeck on under "System Audio Recording Only".

If the icon is hidden behind the notch, open SoundDeck from Spotlight and the menu appears at the pointer.

## Limits

- No volume boost above 100% and no equalizer.
- Settings reset when the app or SoundDeck restarts.
- Some apps with DRM-protected audio cannot be captured.
