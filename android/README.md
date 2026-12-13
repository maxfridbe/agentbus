# The panel on Android

The panel itself on a phone, as one more `panel.<name>`: the same Rust and Cairo code as on Linux and Windows
(`../widget`), laid out for a narrow screen, inside a thin Android app that gives it the screen, touch, the keyboard,
clipboard, speech, sounds and notifications. It has what the Windows panel has, QA reports included
(the attached picture is the panel's own; there is no screen capture).

The phone must reach the nodes' management port (15672): the same LAN, or Tailscale.

## Download

Each [release](https://github.com/maxfridbe/agentbus/releases) has `agentbus-android-arm64-v8a.apk` (64-bit ARM) and `agentbus-android-armeabi-v7a.apk` (32-bit ARM): the architecture in the name, so Obtainium picks the one for the phone.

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
     `~/Downloads` to the phone privately (cable, Taildrop) and press **OPEN BUS FILE** (or copy its text and press
     **PASTE BUS FILE**). Delete the file after.

   Then **TEST AND SAVE**.

Beside the line: **STT** (speech to text on the phone itself: Whisper `base`, as `sttme` runs it on Linux, so the
audio goes nowhere; hold and let go, or tap and it stops when you do; the first press fetches the model, 148 MB, from
Hugging Face; the text waits on the line until you SEND), **KEYS** (the panel's own keyboard, with **PASTE**) and **SEND**.
Tapping the line opens the panel's keyboard; with MENU, **ANDROID INPUT** ON it opens the phone's instead. Back closes
what is open, then puts the app in the background.

The app keeps the connection with a quiet notification; its *Disconnect* takes the phone off the bus. Android may still
delay it in deep sleep: the broker holds the phone's messages for the days its menu's INBOX KEPT says (7 at first), and allowing the app unrestricted battery use
helps.
