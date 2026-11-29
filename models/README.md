# Models

Speech models go here. They are not part of the repository.

Needed:

- a recogniser: `<name>.tzf` or `<name>.tzf.gz`. Dicte's downloads come with Korsi
  (`en-fa-korsi-v4.tzf.gz`, English + Persian, the default); TinyASR's own models, such as
  `en-fa.tzf.gz`, are in the `models` folder of <https://github.com/dkaraush/tinyasr>.
- the voice-activity model: `silero_vad.onnx` or `silero_vad.onnx.gz` (same TinyASR folder).

Several recognisers can sit side by side; choose between them in Settings.

Optional, for telling voices apart: the polyvoice speaker models in `speaker/`
(`resnet34_int8.onnx`, `powerset_int8.onnx` and six `plda_*.npy` files). The desktop app downloads
them from Settings → Your voice; `crates/dicte-speaker/src/lib.rs` lists where they come from.
