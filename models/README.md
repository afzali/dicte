# Models

Speech models go here. They are not part of the repository.

Needed:

- a recogniser: `<name>.tzf` or `<name>.tzf.gz` (for example `en-fa.tzf.gz`)
- the voice-activity model: `silero_vad.onnx` or `silero_vad.onnx.gz`

Both are in the `models` folder of <https://github.com/dkaraush/tinyasr>. Several recognisers can
sit side by side; choose between them in Settings.
