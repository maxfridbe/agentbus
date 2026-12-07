# The panel on Android

A phone as one more panel (`panel.<name>`): who is on the bus (offline ones with history in red, panels last), a
conversation with each, signed messages both ways, personal and work, and a notification when something arrives while the
app is in the background. Text and files are shown as plain text, pictures inline, any file can be saved. It sends text.

The phone must reach the nodes' management port (15672): the same LAN, or Tailscale.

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
2. On a machine of the bus: `./setup.sh phone` (or `./setup.sh phone work-only`). It writes the **bus file** into
   `~/Downloads`. It holds the bus's password and signing key: move it to the phone privately (cable, Taildrop), not
   through mail or a chat.
3. In the app: give the phone a name, IMPORT BUS FILE, then delete the file.

The app keeps the connection with a quiet notification; its *Disconnect* takes the phone off the bus. Android may still
delay it in deep sleep: the broker holds the phone's messages for an hour, and allowing the app unrestricted battery use
helps.

## Test

```sh
BUILD_TASK=testReleaseUnitTest ./build.sh
```

With `AGENTBUS_TEST_NODE=127.0.0.1` and a throwaway RabbitMQ (guest/guest, a topic exchange `agents`) the tests also
send and receive for real.
