# Android

Oscairn on Android phones and tablets (arm64) is groundwork only (#964): the app builds and packs, but it has not
been run on a phone, and it holds no engine yet.

## What is there

- **Profile.** [`hosts/common/profiles/android.json`](../../hosts/common/profiles/android.json), built in as
  `android`. A touch screen with on-screen text entry, stereo audio at 48 kHz, USB MIDI. Every value is an estimate:
  phones differ, so the compute, audio, screen and MIDI sections are marked `estimated`.
- **Audio.** `hosts/audio-device` builds for `aarch64-linux-android` as it is: cpal's AAudio host opens the
  streams and reports AAudio's xrun count, which the engine counts as on Linux. The callback is the same code as
  on every other system, so it allocates nothing and takes no lock.
- **MIDI.** At each Start the app opens every MIDI input Android's MidiManager lists (at most 16) through midir's
  AMidi backend, by `hosts/audio-device`'s `midi` module; it closes them at Stop. AMidi hands over raw packets, so
  each port cuts its bytes into whole messages with the engine's own parser (`hosts/audio/rust/src/midi_stream.rs`:
  running status, real-time bytes inside a message, stray data and cut-off messages skipped, SysEx bounded) and
  queues the short ones in a lock-free single-writer, single-reader queue of 1024 (`hosts/android/rust/src/midi.rs`).
  The audio callback takes them without a lock or an allocation and counts them: the engine is not in this build.
  A full queue drops and counts. The parsing and queue have unit tests; no port has been opened on a phone yet.
- **Plugins.** The CLAP scan (`core/clap-host/rust/src/discovery.rs`) looks in, in order:
  1. `CLAP_PATH`'s folders;
  2. `$HOME/.clap`, the app's private files, for direct and F-Droid builds that download plugins;
  3. each folder in `OSCAIRN_NATIVE_LIB_DIR`: the app's own native-library folder and those of companion plugin
     apps. Google Play builds load plugins from here only, since a store app may not load code it downloaded.

  Android installs an app's native libraries only if they are named `lib*.so`, so a plugin is packaged as
  `lib<name>.clap.so`. On Android only, the scan takes such a file as a `.clap` binary. The app's own library
  (`liboscairn_android.so`) does not end in `.clap.so` and is not scanned. Content packages (`.olib`, `.osound`, `.owf`,
  `.opiano-model`) are data and download freely on every build.
- **App.** [`hosts/android`](../../hosts/android) is a Gradle project: a `NativeActivity` (`MainActivity.java`)
  that sets `HOME` to the app's files folder and `OSCAIRN_NATIVE_LIB_DIR` to its own native-library folder plus
  those of installed apps that declare a receiver for `org.oscairn.action.CLAP_PLUGINS`, then loads
  `liboscairn_android.so` (the manifest's `android.app.lib_name`). The libraries are unpacked on install
  (`useLegacyPackaging`), so the folders hold real files.
- **Native library.** [`hosts/android/rust`](../../hosts/android/rust) (`oscairn-android`) is a crate of its own,
  outside every workspace, so no other build compiles it. Its `android_main` runs Slint's Android backend
  (`backend-android-activity-06`, drawn with Skia) on the activity and shows a status screen: the `android`
  profile's audio, the AAudio stream it opened and its callback, xrun and error counts each second, and the CLAP
  plugins found in the scan's folders. The stream is the default output at the profile's rate, block and channels
  through `hosts/audio-device`, and it plays silence. It opens at the activity's Start and closes at its Stop, not at
  Pause, which comes with every loss of focus (`src/lifecycle.rs`). Output only: an input needs the `RECORD_AUDIO`
  permission, which the app does not ask for yet. The profile, lifecycle and MIDI logic have unit tests that run on a
  computer (`cargo test --manifest-path hosts/android/rust/Cargo.toml`); there the Android dependencies are not built.

## Building

Needed: the Android SDK with an SDK platform and the NDK (Android Studio's SDK Manager, or `sdkmanager
"platforms;android-35" "ndk;28.1.13356709"`), a JDK (Slint's Android backend compiles a small Java helper as it
builds, and Gradle needs one), Gradle 8.9 or later, and the Rust target (`rustup target add aarch64-linux-android`;
`hosts/android/rust/rust-toolchain.toml` asks for it). Skia comes prebuilt: the first build downloads it.

```sh
export ANDROID_HOME=~/Library/Android/sdk         # or ANDROID_SDK_ROOT; on Linux ~/Android/Sdk
export JAVA_HOME=...                               # else javac on PATH
hosts/android/build-android.sh --check             # every tool and path, nothing built, no phone needed
hosts/android/build-android.sh                     # liboscairn_android.so into app/src/main/jniLibs/arm64-v8a
hosts/android/build-android.sh --apk               # gradle assembleDebug: app/build/outputs/apk/debug/app-debug.apk
adb install -r hosts/android/app/build/outputs/apk/debug/app-debug.apk
```

The script takes the NDK from `ANDROID_NDK_HOME`, else the newest one under `$ANDROID_HOME/ndk`, and links with
its clang for API 29 (the app's `minSdk`) directly, so cargo-ndk is not needed. It builds release Rust, with the
crate's lock (`--locked`). Gradle runs it before every APK build (`buildRust`, before `preBuild`), passing the
SDK folder from `local.properties`, so `gradle assembleDebug` or Android Studio alone builds everything. The lock
is resolved for the toolchain's Rust (`rust-version`); after a change to the crate's dependencies, update it with
`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback cargo update`.

The other Rust crates check for Android with only the Rust target, no NDK:

```sh
cargo check --manifest-path hosts/audio-device/Cargo.toml --target aarch64-linux-android
cargo check --manifest-path core/Cargo.toml -p oscairn-clap-host --target aarch64-linux-android
```

## CLAP plugins on Android

A plugin is an arm64 shared library built with the NDK, named `lib<name>.clap.so`. There are three ways to put one
where the scan finds it:

- **In the app's APK.** Copy it into `hosts/android/app/src/main/jniLibs/arm64-v8a/` beside
  `liboscairn_android.so`, then build the APK. The build script replaces only its own library there; the folder is
  not in git.
- **In a companion app.** Its APK carries the plugin in its own `jniLibs/arm64-v8a/`, sets
  `jniLibs.useLegacyPackaging = true`, and declares a receiver for `org.oscairn.action.CLAP_PLUGINS` in its
  manifest. Its native-library folder joins `OSCAIRN_NATIVE_LIB_DIR` the next time
  Oscairn starts. This is the only way for a Google Play build.
- **Sideloaded into the app's files.** Direct and F-Droid builds only, on a debug build for now:
  `adb push libsynth.clap.so /data/local/tmp/` then
  `adb shell run-as org.oscairn sh -c 'mkdir -p files/.clap && cp /data/local/tmp/libsynth.clap.so files/.clap/'`.
  The file lands in `$HOME/.clap`. Loading a plugin from there has not been tried on a phone yet.

The status screen lists what it found. The scan itself (opening each plugin to read its descriptors) is not run yet:
it uses a helper program, which the app does not ship.

## Not done yet

- The UI on Android: `liboscairn_android.so` shows a status screen, not Oscairn's UI. `oscairn-ui` starts the engine
  as a process and talks to it over sockets, which do not port yet (below).
- The engine core and control layer (`core/engine`, `core/control`) do not build for Android yet. About 200 places
  are compiled for Linux only: the worker sandbox, real-time priority, sockets and memory. Android apps run under
  their own seccomp filter and may not take real-time scheduling, so each place needs its own decision. Treating
  Android as Linux everywhere would not be enough.
- The engine and plugin workers are processes the UI starts. Android 10 and later run a program only from the
  native-library folder, so they must be packed as `lib*.so` there and started from it.
- AAudio's low-latency mode: cpal asks for it only with its `realtime` feature, which adds a crate the device's
  offline build does not carry yet. Until then AAudio opens in its default mode.
- MIDI: SysEx is dropped (counted) until the engine plays here; a device plugged in after Start waits for the next
  Start, until the app follows `midi::generation`.
- The app has been built with the NDK and packed by Gradle on a Mac (NDK 28.1, API 35, Gradle 8.10.2), not run on a
  phone or an emulator.
