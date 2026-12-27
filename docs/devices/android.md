# Android

Oscairn on Android phones and tablets (arm64) is groundwork only (#964): nothing runs on a phone yet.

## What is there

- **Profile.** [`hosts/common/profiles/android.json`](../../hosts/common/profiles/android.json), built in as
  `android`. A touch screen with on-screen text entry, stereo audio at 48 kHz, USB MIDI. Every value is an estimate:
  phones differ, so the compute, audio, screen and MIDI sections are marked `estimated`.
- **Audio.** `hosts/audio-device` builds for `aarch64-linux-android` as it is: cpal's AAudio host opens the
  streams and reports AAudio's xrun count, which the engine counts as on Linux. The callback is the same code as
  on every other system, so it allocates nothing and takes no lock.
- **MIDI.** midir's Android backend (AMidi) builds; it has not been opened on a phone.
- **Plugins.** The CLAP scan (`core/clap-host/rust/src/discovery.rs`) looks in, in order:
  1. `CLAP_PATH`'s folders;
  2. `$HOME/.clap`, the app's private files, for direct and F-Droid builds that download plugins;
  3. each folder in `OSCAIRN_NATIVE_LIB_DIR`: the app's own native-library folder and those of companion plugin
     apps. Google Play builds load plugins from here only, since a store app may not load code it downloaded.

  Android installs an app's native libraries only if they are named `lib*.so`, so a plugin is packaged as
  `lib<name>.clap.so`. On Android only, the scan takes such a file as a `.clap` binary. The app's own libraries
  (`liboscairn_ui.so`) do not end in `.clap.so` and are not scanned. Content packages (`.olib`, `.osound`, `.owf`,
  `.opiano-model`) are data and download freely on every build.
- **App.** [`hosts/android`](../../hosts/android) is a Gradle project: a `NativeActivity` (`MainActivity.java`)
  that sets `HOME` to the app's files folder and `OSCAIRN_NATIVE_LIB_DIR` to its own native-library folder plus
  those of installed apps that declare a receiver for `org.oscairn.action.CLAP_PLUGINS`, then loads
  `liboscairn_ui.so`. The libraries are unpacked on install (`useLegacyPackaging`), so the folders hold real files.

## Building

The Rust crates check for Android with only the Rust target, no NDK:

```sh
rustup target add aarch64-linux-android
cargo check --manifest-path hosts/audio-device/Cargo.toml --target aarch64-linux-android
cargo check --manifest-path core/Cargo.toml -p oscairn-clap-host --target aarch64-linux-android
```

Linking needs the NDK. With [cargo-ndk](https://github.com/bbqsrc/cargo-ndk), the libraries go where the app
packs them:

```sh
cargo ndk -t arm64-v8a -o hosts/android/app/src/main/jniLibs build --release
cd hosts/android && gradle assembleDebug
```

## Not done yet

- The UI's Android entry: `oscairn-ui` is a program, not a library. It needs Slint's Android backend and an
  `android_main` built as `liboscairn_ui.so`; those crates are not in the UI's lock yet.
- The engine core and control layer (`core/engine`, `core/control`) do not build for Android yet. About 200 places
  are compiled for Linux only: the worker sandbox, real-time priority, sockets and memory. Android apps run under
  their own seccomp filter and may not take real-time scheduling, so each place needs its own decision. Treating
  Android as Linux everywhere would not be enough.
- The engine and plugin workers are processes the UI starts. Android 10 and later run a program only from the
  native-library folder, so they must be packed as `lib*.so` there and started from it.
- AAudio's low-latency mode: cpal asks for it only with its `realtime` feature, which adds a crate the device's
  offline build does not carry yet. Until then AAudio opens in its default mode.
- Nothing has been built with the NDK, packed by Gradle or run on a phone.
