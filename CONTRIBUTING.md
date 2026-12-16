# Contributing to AtlasTerm

Thank you for helping. AtlasTerm is maintained by Cycl0o0 and licensed under
the GNU AGPL v3.0 only; by contributing you agree that your contribution is
distributed under the same license.

## Development setup

- Rust stable, 1.90 or later (`rust-toolchain.toml` selects stable with
  `rustfmt` and `clippy`).
- A C compiler (for the `ring` crate). No other system library is required.
- The credentials of a map service to run the application: a Mapbox public
  token in `mapbox.api`, a HERE key in `here.api`, a TomTom key in
  `tomtom.api` or an ArcGIS Location Platform key in `arcgis.api` (tests
  need none, never read them and never contact a service).

```sh
cargo build
cargo run -- --location 44.8378,-0.5792
```

To build for Android (Termux) from another machine, install the
`aarch64-linux-android` Rust target and the Android NDK, and point Cargo at
the NDK's compiler for API level 24 (the oldest Android version Termux
supports). On Linux (`darwin-x86_64` instead of `linux-x86_64` on macOS):

```sh
rustup target add aarch64-linux-android
bin=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin
export CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER=$bin/aarch64-linux-android24-clang
export CC_aarch64_linux_android=$bin/aarch64-linux-android24-clang
export AR_aarch64_linux_android=$bin/llvm-ar
cargo build --release --target aarch64-linux-android
```

## Before opening a pull request

```sh
cargo fmt --all
cargo clippy --all-targets -- -D warnings
cargo test --all-targets
```

CI runs the same commands on Linux (x86-64 and ARM64), macOS and Windows,
checks the macOS Intel and Windows ARM64 targets, and verifies dependency
licenses with cargo-deny (`deny.toml`). A pull request must pass all of it.

Guidelines:

- Keep changes focused; explain the user-visible effect in the description.
- Every feature exposed in the interface must work. When something cannot
  work (no network, missing permission, unsupported by a provider), show a
  clear message instead of fake or placeholder data.
- Add tests with the change: unit tests next to the code, HTTP behaviour with
  the wiremock mock server (`tests/api_mock.rs`, `tests/services.rs`),
  fixtures in `tests/fixtures/` (trimmed real Mapbox responses). Never
  commit responses or tiles of HERE, TomTom or Esri, whose terms do not
  allow publishing them: write test data of the same shape with made-up
  content.
  See [docs/testing.md](docs/testing.md).
- New files start with `// SPDX-License-Identifier: AGPL-3.0-only`.
- New dependencies must be justified and use an AGPL-compatible license;
  `cargo deny check licenses` must pass.
- Never commit a real token or key (`*.api` files are ignored by Git) or
  log one; credentials are shortened in every message and log line.
- Never log positions, coordinates or search text.
- Update the documentation (README, `docs/`) and `CHANGELOG.md` when
  behaviour changes. Documentation describes only what is implemented.

## Project layout

See [docs/architecture.md](docs/architecture.md).

## Release process

Releases are built and published by `.github/workflows/release.yml` when a
tag `vX.Y.Z` is pushed.

1. Update `version` in `Cargo.toml` and run `cargo check` so that
   `Cargo.lock` follows.
2. Add a `## [X.Y.Z] - YYYY-MM-DD` section at the top of `CHANGELOG.md`
   (the release notes are taken from it).
3. Commit, then tag and push:

   ```sh
   git tag -a vX.Y.Z -m "AtlasTerm X.Y.Z"
   git push origin main vX.Y.Z
   ```

4. The workflow then:
   - runs the whole CI workflow (formatting, Clippy, tests, target checks,
     licenses) and stops if anything fails;
   - checks that the tag matches `Cargo.toml` and that `CHANGELOG.md` has a
     section for the version;
   - builds release binaries:
     - Linux `x86_64-unknown-linux-gnu` (Ubuntu 22.04 runner) and
       `aarch64-unknown-linux-gnu` (Ubuntu 22.04 ARM runner): `.tar.gz`,
       `.deb` (cargo-deb) and `.rpm` (cargo-generate-rpm);
     - macOS `aarch64-apple-darwin`, `x86_64-apple-darwin` and a universal
       binary (`lipo`, ad-hoc signed): `.tar.gz`;
     - Windows `x86_64-pc-windows-msvc`: `.zip` and a portable `.exe`;
       `aarch64-pc-windows-msvc` is experimental: its failure does not block
       the release, and it is published only when it builds;
   - generates `SHA256SUMS` for every file;
   - creates the GitHub release with the notes and all files.

A failed run publishes nothing; fix the problem, delete the tag
(`git push --delete origin vX.Y.Z` and `git tag -d vX.Y.Z`), and tag again.
