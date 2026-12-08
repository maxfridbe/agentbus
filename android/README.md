# The panel on Android

The panel itself on a phone, as one more `panel.<name>`: the same Rust and Cairo code as on Linux and Windows
(`../widget`), laid out for a narrow screen, inside a thin Android app that gives it the screen, touch, the keyboard,
clipboard, speech, sounds and notifications. It has what the Windows panel has (no QA reports: those are filed by the
bus's scripts).

The phone must reach the nodes' management port (15672): the same LAN, or Tailscale.

## Download

Each [release](https://github.com/maxfridbe/agentbus/releases) has `agentbus-android.apk`.

## Build

Needs only podman or docker (this is [AndroidBase](https://github.com/maxfridbe/AndroidBase)'s build system):

```sh
cd android
BUILD_TASK=assembleRelease ./build.sh     # output/agentbus/agentbus-<version>-release.apk
```

The first build also makes the image that cross-compiles Cairo (`native/`), which takes a while and about 5 GB.
It makes a signing key in `~/.config/agentbus-android`. Keep it: an APK signed with another key cannot
update an installed app (uninstall first). It is not in the repository.

## Set up

1. Install the APK (copy it to the phone and open it, or `adb install`).
2. The app opens on **SERVER AND KEYS** (later: MENU, BUS). Either
   - type or paste the node addresses, the user and password (`~/.config/rabbitmq/credentials`) and the signing keys
     (`signing.key`, `signing.work.key`), or
   - run `./setup.sh phone` (or `./setup.sh phone work-only`) on a machine of the bus, move the file it writes in
     `~/Downloads` to the phone privately (cable, Taildrop), copy its text and press **PASTE BUS FILE**. Delete the file
     after.

   Then **TEST AND SAVE**.

Under the line: **ANDROID** (the phone's keyboard; tapping the line brings it too), **PASTE**, **TALK** (the phone's
speech recognition, which may send the audio to its maker; the text waits on the line until you SEND), **KEYS** (the
panel's own keyboard) and **SEND**. Back closes what is open, then puts the app in the background.

The app keeps the connection with a quiet notification; its *Disconnect* takes the phone off the bus. Android may still
delay it in deep sleep: the broker holds the phone's messages for an hour, and allowing the app unrestricted battery use
helps.
