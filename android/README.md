# Dicte for Android

A voice keyboard: switch to it from any keyboard, speak, and the text goes into the focused
field. Recognition runs on the phone through the same Rust engine as the desktop app. The app
requests no internet permission.

## How it works

- `crates/dicte-android` (Rust) exposes the recogniser and the personal-dictionary rules through
  JNI as `libdicte_android.so`.
- `app/` (Kotlin, no third-party libraries) is the keyboard (`DicteIme`), the set-up and settings
  screen (`MainActivity`), microphone capture (`Dictation`) and the history database.
- The speech model travels inside the APK and is copied to the app's private storage on first
  launch.

Text that is still being recognised is shown in the field as composing text (underlined) and
becomes final sentence by sentence.

## Building

1. Put the models in `models/` at the repository root (see `models/README.md`).
2. Build the native library and copy the models into the app:

   ```
   rustup target add aarch64-linux-android x86_64-linux-android
   .\build-native.ps1
   ```

   This needs the Android NDK, installed through Android Studio's SDK manager.
3. Build the APK:

   ```
   .\gradlew.bat assembleDebug
   ```

   The result is `app/build/outputs/apk/debug/app-debug.apk`.

Only the Windows build scripts exist so far (`build-native.ps1`, `gradlew.bat`).

## Testing without speaking

In a debug build, a 16 kHz mono 16-bit WAV file at
`/sdcard/Android/data/io.github.afzali.dicte/files/test.wav` is used in place of the microphone.
