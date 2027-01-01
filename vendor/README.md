## tinyasr

Unmodified Rust sources, manifest, README and Apache-2.0 license from
[dkaraush/tinyasr at 82df8aa](https://github.com/dkaraush/tinyasr/tree/82df8aaa266baacd80f54f80459028dd24e55b31).
The upstream repository includes model weights, so only the library is vendored.
The language assignments in `assets/config/asr/tinyasr.json` follow that revision's
`models.json`. File sizes and SHA-256 values are from the corresponding Hugging Face
LFS objects at the revision pinned in the catalogue. VoiceX downloads only the chosen
pack and Silero VAD, and uses the Rust API with default features.
