# `kirja-model`

Runs the language model that suggests accounts, and the OCR that reads receipt photos, for the desktop app. The app starts it as a separate
process and they exchange JSON lines on stdin and stdout, see
[`protocol.rs`](../crates/kirja-suggest/src/protocol.rs). When it ends, its memory is free. It ends by
itself after three minutes without questions.

It is not part of the main workspace, because:

- the engine, [llama.cpp](https://github.com/ggml-org/llama.cpp), is C++. The program itself is Rust and
  uses the bindings of [`llama-cpp-2`](https://crates.io/crates/llama-cpp-2). Building them needs CMake,
  a C++ compiler and Clang, which nobody needs for the rest of kirja
- it is built for processors with AVX2, and the app for older ones too. The app checks the processor first.

## Building

```bash
sudo apt install cmake clang        # Ubuntu
./scripts/build-model-helper.sh     # from the root of the repository
```

The script copies the program next to the desktop app in `target/debug` and `target/release`, where the
app looks for it. Without it the app works as usual and does not show the feature.

`build.yml` builds it for releases, and signs and packs it with the app (`src-tauri/tauri.model.conf.json`).
`model-helper.yml` builds and packs it on every system when something it depends on has changed.

## Reading photos

The OCR (`src/ocr.rs`) runs two models of PaddleOCR with [`rten`](https://crates.io/crates/rten), which is
Rust. `src/latin.txt` has the characters of the second one, from its `inference.yml`. Of 48 made-up receipt
photos, it read the seller right from 47, in about 1 s each.

## Measuring with a ledger

The trials so far were made with invented purchases. To see how well it works for a real ledger, run
this on your own computer. It opens the ledger only for reading and prints only totals:

```bash
cargo run --release -p kirja-suggest --example evaluate -- \
    yritys.kirja target/release/kirja-model \
    ~/.local/share/fi.kirja.desktop/models/kirja-gemma-4-E2B-Q4_0.gguf
```

With `--details` it also shows each purchase. Don't share that output.

| Measured on a Ryzen AI 5 PRO 340, 4 threads | |
|---|---|
| Right, of the 38 invented purchases with one clear account | 36 (33 with the model of kirja 0.29) |
| Shown (confidence at least 90 %), of 42 | 32, all right (22, of which 21 right) |
| Time for one purchase | 0.6 s, and 11 s for the first |
| Peak memory | 2.8 GB |
| Peak memory of the small model, with photos | 0.8 GB |

About 20 of the 38 have a seller that is also in the training data, so they show less than sellers the
model hasn't seen. Of the 15 others, 14 were right. `training/README.md` has the results with sellers of open data.
