# packaging plasma

every github release automatically builds and attaches:
- `plasma-x86_64-unknown-linux-gnu.tar.gz` + `.sha256`
- `plasma-aarch64-unknown-linux-gnu.tar.gz` + `.sha256`
- `plasma-aarch64-apple-darwin.tar.gz` + `.sha256`
- `plasma-x86_64-apple-darwin.tar.gz` + `.sha256`
- `plasma-x86_64-pc-windows-msvc.zip` + `.sha256`
- `plasma_<ver>_amd64.deb` + `.sha256` (ubuntu/debian)
- `plasma_<ver>_arm64.deb` + `.sha256` (ubuntu/debian arm64)
- `plasma.scoop.json` (rendered scoop manifest with real sha256)
- `plasma.rb` (rendered homebrew formula with real sha256s)
- `SHA256SUMS.txt`

## publishing to external package managers (one-time setup)

### scoop (windows)
1. create a public github repo: `snipe1337/scoop-bucket`
2. copy the release's `plasma.scoop.json` to `bucket/plasma.json`
3. users install with:
   ```powershell
   scoop bucket add snipe1337 https://github.com/snipe1337/scoop-bucket
   scoop install plasma
   ```

### homebrew (macos & linux)
1. create a public github repo: `snipe1337/homebrew-tap`
2. copy the release's `plasma.rb` to `Formula/plasma.rb`
3. users install with:
   ```bash
   brew tap snipe1337/tap
   brew install plasma
   ```

### winget (windows)
1. fill in `InstallerSha256` from `SHA256SUMS.txt` in `packaging/winget/snipe1337.plasma.installer.yaml`
2. open a pr to `microsoft/winget-pkgs` under `manifests/s/snipe1337/plasma/<version>/`
3. users install with `winget install snipe1337.plasma`

### aur (arch linux)
1. fill in the real sha256s from `SHA256SUMS.txt` in `packaging/aur/PKGBUILD`
2. push to `ssh://aur@aur.archlinux.org/plasma-bin.git`
3. users install with `yay -S plasma-bin`

### crates.io
1. run `cargo login`
2. note: check whether `plasma` is available on crates.io (otherwise rename the published cli package to `plasma-pm` with `[[bin]] name = "plasma"`).
