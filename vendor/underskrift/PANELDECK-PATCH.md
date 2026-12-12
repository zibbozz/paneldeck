# underskrift 0.1.4 (vendored, patched for Paneldeck)

Copy of `underskrift` 0.1.4 from crates.io (https://github.com/kushaldas/underskrift, BSD-2-Clause), used through
`[patch.crates-io]` in Paneldeck's `Cargo.toml` for the digital signature of the PDF tools (#524,
`src/pdf_tools/sign.rs`). Only `src/`, `Cargo.toml` and `README.md` are copied (no tests, examples or fixtures).

Changes (marked "Paneldeck patch" in the source):

- `tsp-ltv` is used with `default-features = false`. Upstream pulls it in with its default features (`tsp`, `ltv`,
  `blocking`), which bring in `reqwest`/`tokio`/`hyper` and the code for timestamp servers, OCSP and CRL downloads –
  even when underskrift itself is built without `tsp`/`ltv`. Paneldeck signs and verifies offline and must never
  contact a server without a click, so the network code is not compiled in at all.
- The features `tsp`, `ltv` and `blocking` forward to `tsp-ltv/tsp`, `tsp-ltv/ltv` and `tsp-ltv/blocking`, so the
  crate behaves as upstream when those features are switched on (Paneldeck does not).
- `src/verify/cms_verify.rs`: upstream does not build with `verify` but without `tsp` (it calls the TSTInfo parser
  of tsp-ltv unconditionally). Without `tsp`, `verify_timestamp_token` and `verify_doc_timestamp` now return an
  error, which the verifier reports as an issue ("timestamp not verifiable"); the signature itself is still checked.
  The two time helpers only used by that code (`chrono_to_der_datetime`, `parse_generalized_time_bytes`) carry
  `#[cfg_attr(not(feature = "tsp"), allow(dead_code))]`.
- `[[example]]`/`[[test]]`/`[[bench]]` targets are removed (their files are not copied).
- Zero padding of `/Contents` (`src/core/parser.rs` `cms_without_padding`, used by `core/parser.rs`,
  `verify/extractor.rs` and `inspect/cms.rs`): upstream popped every trailing `0x00`, which also removed the last byte
  of a CMS whose signature value ends with `0x00` (about 1 in 256 signatures) – the signature then could not be parsed
  and was reported as invalid. The CMS length is now read from the outer DER header; the old trimming is only the
  fallback for an indefinite (BER) length.

To update: copy the new crate source (`src/`, `Cargo.toml`, `README.md`) over this folder, re-apply the
`Cargo.toml` changes, rebuild and check that `cargo tree -i reqwest` finds nothing.

## Licence

Upstream (commit 17bca3c4) and the crate archive contain no licence file; `Cargo.toml` and `README.md` only say
`BSD-2-Clause`. The licence text with the copyright holder is in `tools/license-extra/underskrift-BSD-2-Clause.txt`
(mapped in `tools/gen_licenses.py`, `EXTRA_MAP`) and therefore part of `THIRD_PARTY_LICENSES.txt`.

## Network check (2026-12-12, Cargo.lock of branch `feat/524-pdf-redact-sign`)

`cargo tree -i <crate>` once with `--target x86_64-pc-windows-msvc` and once with `-e normal --target all`:

| Crate | `--target x86_64-pc-windows-msvc` | `-e normal --target all` |
|---|---|---|
| `reqwest` | not in the lock file ("did not match any packages") | not in the lock file |
| `hyper` | not in the lock file | not in the lock file |
| `tokio` | nothing to print (not built for Windows) | only via `wasm-bindgen-futures` (wasm32 targets of cpal, eframe, winit, rfd, pdfium-render), not via underskrift |
| `ureq` | nothing to print | only Paneldeck itself (`[target.'cfg(unix)'.dependencies]`, HTTPS for updates/LLM since #149, existed before #524) |

`cargo tree -i tsp-ltv -e features --target all` shows no enabled tsp-ltv feature (no `tsp`, `ltv`, `blocking`);
underskrift is built with `verify` and `visual` only. `cargo tree -p underskrift -e normal --target all` contains no
HTTP, socket or async-runtime crate. The signing code therefore cannot reach the network.
