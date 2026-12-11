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

To update: copy the new crate source (`src/`, `Cargo.toml`, `README.md`) over this folder, re-apply the
`Cargo.toml` changes, rebuild and check that `cargo tree -i reqwest` finds nothing.
