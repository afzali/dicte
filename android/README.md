# Dicte for Android

A voice keyboard: switch to it from any keyboard, speak, and the text goes into the focused
field. Recognition runs on the phone through the same Rust engine as the desktop app. The app
requests no internet permission.

The app also has:

- **Your voice:** record a short reading once; "Only my voice" (off, normal, strict) then leaves
  out the words of other people nearby while you dictate.
- **Transcribing recordings:** pick an audio file; it becomes text on the phone, with speakers
  told apart ("Speaker 1", "Speaker 2"… and you, by your voice). Transcripts are kept until you
  delete them. Each opens on its own page: times and speaker names on or off, text direction,
  playing the recording paragraph by paragraph, correcting paragraphs and words (also into the
  dictionary), renaming speakers, and copying, sharing or saving as a nepi JSON book.

## How it works

- `crates/dicte-android` (Rust) exposes the recogniser, the personal-dictionary rules, the
  voiceprint and live voice filter, and file transcription (a background job polled from Kotlin)
  through JNI as `libdicte_android.so`.
- `app/` (Kotlin, no third-party libraries):
  - `DicteIme`: the keyboard. `Dictation`: microphone capture.
  - `MainActivity`: set-up and settings, your voice, transcribing a recording.
  - `Voice`: recording the voice. `Transcripts`: saved transcripts (one JSON file each).
  - `TranscriptActivity`: one transcript.
- The speech model (Korsi by default) and the speaker models travel inside the APK and are copied
  to the app's private storage on first launch.

Text that is still being recognised is shown in the field as composing text (underlined) and
becomes final sentence by sentence.

## Building

1. Put the models in `models/` at the repository root (see `models/README.md`): the speech model
   to pack (`en-fa-korsi-v4.tzf.gz` by default), `silero_vad.onnx.gz`, and the speaker models in
   `models/speaker/`.
2. Build the native library and copy the models into the app:

   ```
   rustup target add aarch64-linux-android x86_64-linux-android
   .\build-native.ps1
   .\build-native.ps1 -Model en-fa    # pack another speech model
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
