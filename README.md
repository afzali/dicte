# Dicte

**English** · [فارسی](README.fa.md)

Speak instead of typing, in any application. Fully offline.

Hold a shortcut (Ctrl + Win by default), talk, release: the text appears wherever your cursor
is: a browser, an editor, a chat window. Recognition runs on your own CPU with a ~30 MB model.
Nothing you say leaves the computer and no account is needed. The only time Dicte goes online
is when you ask it to download another model (a speech model, or the speaker recognition models
if they are missing).

## Features

- Works in every text field, through a global shortcut or the small floating bar. The bar is a
  thin glass line until you point at it; put it at the top or bottom of the screen or in a corner.
- Hold-to-talk or press-to-toggle.
- Live preview of what is being recognised, with punctuation and capitalisation.
- Local history, grouped by day: what you said, when, and in which application, with your word
  count, words per minute and days in a row. Audio is never stored.
- Personal dictionary: fix words the model gets wrong, expand short phrases into longer text.
- Keywords: names and terms (Kubernetes, a colleague's name) that recognition listens out for.
  In tests, six unusual names the model got wrong were all recognised once added as keywords.
- Persian writing rules: half-spaces in verbs and before suffixes («می‌رود»، «کتاب‌ها») decided
  by verb stem, so ordinary words such as «میدان» are never touched; Persian punctuation; digits
  0-9 by default, ۰-۹ as an option.
- Words the model was unsure of are listed under each dictation, with a suggestion from your own
  vocabulary. Correct a dictation in History and Dicte offers to remember the fix.
- Transcribe audio files (MP3, M4A, WAV, FLAC, OGG and more), such as a two-hour meeting, in
  the background on several threads. Transcripts are kept in a list until you delete them; open
  one to read it right-to-left or left-to-right, play the recording back paragraph by paragraph,
  correct paragraphs, and export it as text, Markdown or a JSON book for nepi (imported with
  nepi's "import data"; each sentence with its time, each paragraph with its speaker, and the
  words to check as nepi review suggestions with their confidence), with or without time stamps.
- Correcting a transcript: the words the recogniser was unsure of are listed with a suggestion or
  how sure it was; fix any word in one paragraph or everywhere, and add the fix to the dictionary
  so later dictations get it right.
- Speakers told apart in recordings ("Speaker 1", "Speaker 2"…), which you can name or correct
  afterwards. Record your voice once (about 20 seconds) and your own words are labelled with your
  name.
- Only my voice: while you dictate, the words of other people nearby are left out (normal or
  strict). It cannot separate two people speaking at the same moment.
- Speech models: Korsi, an English + Persian model fine-tuned for Dicte, comes with the app and
  is the default. Nine more TinyASR models cover 15 languages: pick one in Settings and it is
  downloaded on the spot.
- The interface is translatable; English and Persian are included, with right-to-left layout.
- Portable: one executable plus a `models` folder. Settings and history live in `data` next to it.
- Optionally starts with Windows, quietly in the background.
- Export your settings and dictionary to a file and import them on another computer.

## Status

| Platform | State |
|---|---|
| Windows 10/11 (x64) | Working |
| Android 8+ (voice keyboard) | Preview, see [`android/`](android) |
| Linux, macOS | Planned; only `crates/dicte-platform` needs a backend |

## Download

Get the latest build from the [Releases page](../../releases/latest). Both include Korsi, an
English + Persian model fine-tuned from TinyASR's, and the speaker recognition models. Korsi is
used unless you pick another model in Settings. On Android everything above is there too: the
voice keyboard with "only my voice", and transcribing recordings with speakers.

- **Windows:** unzip `Dicte-windows-x64.zip` anywhere and run `dicte.exe`. Nothing is installed.
- **Android:** install `Dicte-android-preview.apk`, open Dicte and follow the set-up steps. It is
  a preview build signed with a debug key.

## Using it

1. Put the cursor in any text field.
2. Hold **Ctrl + Win** and speak. Release to finish. Or click the floating bar to start and stop.
3. Click the language chip on the bar (`AUTO`, `FA`, `EN`) to fix the spoken language; one
   language is faster and more accurate than automatic.

Right-click the bar, or click the tray icon, to open the window with history, dictionary and
settings.

Text is inserted through the clipboard by default (your previous clipboard text is put back and
the dictated text is kept out of the clipboard history). A key-by-key typing mode is available in
Settings; it never touches the clipboard but is slower. Dicte cannot type into windows that run
as administrator unless it runs as administrator too.

## Models

Dicte uses [TinyASR](https://github.com/dkaraush/tinyasr) models. The `models` folder next to the
executable (or at the repository root when developing) needs:

- one recogniser. The downloads include `en-fa-korsi-v4.tzf.gz` (**Korsi**: English + Persian,
  fine-tuned from TinyASR's `en-fa`), which is used whenever no other model was chosen. TinyASR
  itself publishes `en-fa` and Arabic, Russian/Ukrainian, Spanish/Italian/Portuguese,
  French/German, Chinese, Indonesian/Malay, Khmer and Uzbek models.
- `silero_vad.onnx.gz`

The desktop app lists the models it finds and every TinyASR model under Settings → Speech model,
and downloads the one you pick (about 30 MB, straight from the TinyASR repository; `HTTPS_PROXY`
is honoured). Korsi is not in TinyASR's repository, so it comes only with Dicte's downloads. You
can also copy model files into the folder by hand; they may stay gzipped. On Android the app
packs one model (Korsi; `build-native.ps1 -Model <id>` packs another).

Telling voices apart uses the [polyvoice](https://github.com/ekhodzitsky/polyvoice) models
(WeSpeaker ResNet34 and pyannote segmentation, INT8, about 9 MB) in `models/speaker`. They come
with both downloads; if they are missing, Settings → Your voice downloads them. They run on this
computer like everything else; your voice is kept only as a voice signature
(`data/voiceprint.bin`), never as a recording.

## Building

Requires a recent stable Rust toolchain (1.94 or newer).

```
cargo build --release -p dicte-desktop
```

The executable is `target/release/dicte.exe`. To try a model without the interface:

```
cargo run --release -p dicte-cli -- recording.wav fa
cargo run --release -p dicte-cli -- --mic
cargo run --release -p dicte-cli -- --transcribe meeting.mp3 4 --timestamps --speakers
cargo run --release -p dicte-cli -- --only-me my-reading.wav dictation.wav
```

Run the tests with `cargo test --workspace`. Setting `DICTE_TEST_WAV` to a 16-bit WAV file makes
Dicte use that file in place of the microphone, which is how the dictation flow is tested without
speaking.

## Layout

| Path | What it is |
|---|---|
| `crates/dicte-core` | Engine interface, microphone capture, resampling, file transcription, transcripts (text, Markdown, nepi JSON), playing a recording back, settings, history. No OS-specific code. |
| `crates/dicte-text` | Persian normalisation (half-spaces, letters, punctuation, digits) and the learned vocabulary with spelling suggestions. No dependencies; builds for WebAssembly. |
| `crates/dicte-speaker` | Who is speaking: the user's voiceprint, the live "only my voice" filter, speaker labels for recordings (polyvoice). |
| `crates/dicte-engine-tinyasr` | The TinyASR backend. Another local model is another crate implementing `dicte_core::engine::Engine`. |
| `crates/dicte-platform` | Global shortcut, inserting text into the focused field, overlay window. One module per operating system. |
| `crates/dicte-desktop` | The desktop application: Slint interface, tray icon, translations (`locales/*.toml`). |
| `crates/dicte-cli` | Command line: transcribe a WAV file, the microphone or any audio file (with speakers), and try "only my voice" on a recording. |
| `crates/dicte-android` | The recogniser, speakers and file transcription exposed to Android through JNI. |
| `android/` | The Android app (Kotlin): the voice keyboard, transcribing recordings, transcripts. |
| `vendor/tinyasr` | TinyASR source with Dicte's additions (keyword biasing, word confidence), marked "Dicte" in the code. |

## Translating

Copy `crates/dicte-desktop/locales/fa.toml` to `<language code>.toml` and translate the
right-hand sides. Drop the file into a `locales` folder next to the executable to use it without
rebuilding, or add it to `BUILT_IN` in `crates/dicte-desktop/src/i18n.rs` to ship it.

## Settings file

`data/config.toml` is plain TOML and safe to edit by hand while Dicte is closed. Set
`DICTE_DATA_DIR` or `DICTE_MODELS_DIR` to keep data or models elsewhere.

## License

GPL-3.0-or-later, as required by TinyASR and its models (Korsi too, as a fine-tuned TinyASR
model). Voice activity detection is [Silero VAD](https://github.com/snakers4/silero-vad) (MIT).
Speaker recognition is [polyvoice](https://github.com/ekhodzitsky/polyvoice) (MIT); its models are
WeSpeaker ResNet34 (Apache-2.0), pyannote segmentation (MIT) and VBx PLDA parameters (CC-BY-4.0).
The interface typeface is [Vazirmatn](https://github.com/rastikerdar/vazirmatn) (SIL Open Font
License).
