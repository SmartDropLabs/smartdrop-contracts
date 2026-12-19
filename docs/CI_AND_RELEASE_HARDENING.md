# CI Caching, Release Verification & Snapshot Hygiene (#796, #803, #804)

- **Cargo Registry Caching (#803):** Use `Swatinem/rust-cache@v2` with `workspaces: soroban` in `.github/workflows/ci.yml` to cache registry and build artifacts between runs.
- **Release Integrity (#804):** Require signed git tags (`git tag -s`) and publish `SHA256SUMS` checksums for all release WASM binaries in `.github/workflows/release.yml`.
- **Snapshot Hygiene (#796):** Run `soroban` tests without `UPDATE_SNAPSHOTS=1` in normal PRs so `test_snapshots/` diffs stay minimal and deterministic.
