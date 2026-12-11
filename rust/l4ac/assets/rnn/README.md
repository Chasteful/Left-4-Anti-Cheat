# m1-rnn.dat — embedded MX rotation model

This is the unmodified checkpoint MX (Mineland Xcalibur) ships at
`src/main/resources/ml/m1-rnn.dat`, embedded into `l4ac.exe` with
`include_bytes!` so a deployment cannot drift from the code that was tested
against it.

| property | value |
| --- | --- |
| size | 650,482 bytes |
| sha256 | `7A2A904CF8B96C946715D83FAB56946E362DEC258D95CFB52814CB5B35A6BA8E` |
| format | Millennium `RNNModelML` v6, big-endian (see `src/modules/aim/ml/net.rs`) |
| shape | 16 inputs / 48 hidden / 2 Bi-LSTM layers / attention pooling |
| arrays | 61 length-prefixed `f64` arrays = 81,264 weights |
| license | The Unlicense (public domain) — MX repository `LICENSE` |

The file is only read by `crate::modules::aim::ml` (parser + inference port). The parser
validates the magic, version, architecture and every array length, so a
corrupted asset makes `crate::modules::aim::ml::model()` return `None` instead of panicking.

Do not regenerate or retrain this file as part of a build: it is the exact
artifact the golden vectors in `tests/data/rnn_golden.txt` were produced from.
