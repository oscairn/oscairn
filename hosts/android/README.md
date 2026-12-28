# hosts/android

The Android app (#964): a Gradle project whose `NativeActivity` loads `liboscairn_android.so`, built from
[`rust/`](rust) by [`build-android.sh`](build-android.sh). What it does, how to build it and what is not done yet are
in [docs/devices/android.md](../../docs/devices/android.md).

- `rust/src/android.rs`: `android_main`, Android only. Opens AAudio and every MIDI input at Start, closes them at
  Stop.
- `rust/src/lifecycle.rs`: when the stream and the MIDI inputs are open.
- `rust/src/midi.rs`: AMidi's raw packets cut into whole messages and queued for the audio thread without a lock
  or an allocation; hostile packets are bounded.
- `rust/src/profile.rs`: the `android` profile's audio.

On a computer, `cargo test --offline --manifest-path hosts/android/rust/Cargo.toml` runs the lifecycle, MIDI and
profile tests; the Android dependencies are not built there.
