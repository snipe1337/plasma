# contributing to plasma

made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat

## workflow

1. fork and branch from `main`.
2. keep code idiomatic, lowercase in user-facing text, and avoid unnecessary `unsafe`.
3. before opening a pr, run:
   ```bash
   cargo fmt --all -- --check
   cargo clippy --workspace --all-targets -- -D warnings
   cargo test --workspace
   ```
4. add unit/integration tests for bug fixes and new behavior.
5. never fabricate benchmark numbers — include reproducible scripts and raw output.
