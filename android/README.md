# The panel on Android

A phone as one more panel (`panel.<name>`): who is on the bus (offline ones with history in red, panels last), a
conversation with each, signed messages both ways, personal and work, and a notification when something arrives while the
app is in the background. Text and files are shown as plain text, pictures inline, any file can be saved. It sends text.

The phone must reach the nodes' management port (15672): the same LAN, or Tailscale.

## Download

Each [release](https://github.com/maxfridbe/agentbus/releases) has `agentbus-android.apk`.

## Build

Needs only podman or docker (this is [AndroidBase](https://github.com/maxfridbe/AndroidBase)'s build system):

```sh
cd android
BUILD_TASK=assembleRelease ./build.sh     # output/agentbus/agentbus-<version>-release.apk
```

The first build makes a signing key in `~/.config/agentbus-android`. Keep it: an APK signed with another key cannot
update an installed app (uninstall first). It is not in the repository.

## Set up

1. Install the APK (copy it to the phone and open it, or `adb install`).
2. Name the phone, then give it the bus in one of these ways (MENU in the app):
   - **Server and keys**: type or paste the node addresses, the user and password (`~/.config/rabbitmq/credentials`) and
     the signing keys (`signing.key`, `signing.work.key`). TEST AND SAVE tries them first.
   - **A bus file**: `./setup.sh phone` (or `./setup.sh phone work-only`) on a machine of the bus writes it into
     `~/Downloads`. Move it to the phone privately (cable, Taildrop), then IMPORT BUS FILE, or copy its text and PASTE BUS
     FILE. Delete the file after.

Under a conversation's line: **KEYS** (the panel's own keyboard), **ANDROID** (the phone's), **PASTE**, and **VOICE**
(the phone's speech recognition, which may send the audio to its maker; the text waits on the line until you SEND).

The app keeps the connection with a quiet notification; its *Disconnect* takes the phone off the bus. Android may still
delay it in deep sleep: the broker holds the phone's messages for an hour, and allowing the app unrestricted battery use
helps.

## Test

```sh
BUILD_TASK=testReleaseUnitTest ./build.sh
```

With `AGENTBUS_TEST_NODE=127.0.0.1` and a throwaway RabbitMQ (guest/guest, a topic exchange `agents`) the tests also
send and receive for real.
