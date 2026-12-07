# Dependencies

Four Cargo projects, each with its own lockfile: the app workspace (root plus `crates/ytm-core`),
`handoff-relay`, `server` (the Jam worker) and `server/smoke`. `.github/scripts` holds the CI labeler
check's npm dependencies (`package-lock.json`).

## Checks

- Each Cargo project: `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked`,
  `cargo audit`. Then run the app (a build alone is not a check).
- `.github/scripts`: `npm ci --ignore-scripts`, then `node .github/scripts/check-labeler.cjs` from the root.
- A fresh release (under a day old) waits for the next update unless it fixes a security advisory.

## Holds

- `curve25519-dalek` 4.1 (RUSTSEC-2026-0620, a scalar multiplication bug in the AVX-512 backend): it comes
  through `spake2` 0.4, and the only `spake2` that takes curve25519-dalek 5 is `0.5.0-pre.0`. The AVX-512
  backend is opt-in on nightly, which this build does not use.
- Majors not yet taken, each needing the app run on a desktop: egui/eframe 0.38, wgpu 31, wry 0.58,
  tao 0.38, tray-icon 0.28, global-hotkey 0.11, reqwest 0.13, rodio 0.23, symphonia 0.6, souvlaki 0.9
  (vendored), rfd 0.18, lofty 0.26, rquickjs 0.15, keyring 4, the RustCrypto 0.11/0.13 family and
  `windows` 0.101.
- `rusqlite` 0.43 needs its `fallible_uint` feature, because `ytm-core` reads `u64` columns.

## Known audit warnings

Unmaintained or unsound crates with no fixed release, all transitive: `chrono`, `paste`,
`proc-macro-error`, `glib` 0.18 (through `gtk` 0.18 on Linux), and `zbus_names`/`zvariant` (D-Bus on Linux).
