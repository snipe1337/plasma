# plasma benchmarks

made by ryze ([github.com/snipe1337](https://github.com/snipe1337)) · [discord.gg/cse](https://discord.gg/cse) · [grave.lat](https://grave.lat)

all numbers below are **real measured results** from running `scripts/benchmark.ps1` and the end-to-end smoke test on the actual release build.

## environment

- os: microsoft windows 11 home single language (10.0.26300)
- cpu: intel(r) core(tm) i7-14700hx (28 logical cores)
- ram: 15.7 gb
- rustc: 1.99.1 (`58cf8f9c3 2026-10-13`), release profile (`opt-level = 3`, `lto = "fat"`, `codegen-units = 1`, `panic = "abort"`, `strip = true`)
- plasma version: `0.1.0`

## measured results (linux x86_64 vps)

source: `./plasma benchmark` (25 warm iterations on ubuntu vps, `linux / x86_64`)

- os: ubuntu 26.04.1 lts (resolute raccoon) `x86_64`
- kernel: linux `7.0.0-1015-oracle` (kvm/qemu)
- cpu: amd epyc 7551 32-core (2 vcpu) @ 2.00 ghz
- ram: 7.75 gib (swap disabled)
- disk: 44.03 gib ext4

| metric | measured value | notes |
|---|---|---|
| binary size | **8.7 mb** | single native executable, no node.js runtime required |
| daemon idle cpu | **0.00%** | reported by `plasma benchmark` |
| daemon rss | **11.5 mb** | measured on ubuntu vps with active managed workload |
| warm ipc `ping` latency | **0.18 ms avg** (p95 **0.22 ms**) | 25 warm iterations over unix domain socket |
| warm ipc `list` latency | **0.29 ms avg** (p95 **0.33 ms**) | 25 warm iterations over unix domain socket |

## measured results (windows x86_64)

| metric | measured value | notes |
|---|---|---|
| stripped binary size | **7.73 mb** | single native exe, no node.js runtime required for plasma |
| daemon idle cpu | **0.00%** | reported by `plasma benchmark` / `plasma report` |
| daemon rss (windows, idle) | **17.8 mb** | initial idle daemon right after startup |
| daemon rss (windows, 2 managed node apps + host metrics) | **20.9 mb** | measured separately from managed app rss (`31.4 mb` each) |
| warm ipc `ping` latency | **0.07 ms avg** (p95 **0.10 ms**) | 30 warm iterations over windows named pipe |
| warm ipc `list` latency | **0.11 ms avg** (p95 **0.20 ms**) | 30 warm iterations over windows named pipe |
| warm cli `plasma ping` end-to-end | **40.68 ms avg** (p95 **65.04 ms**) | includes full windows process creation overhead (20 runs) |

## engineering targets status

- single native executable under 20 mb stripped: **met (8.7 mb linux / 7.73 mb windows)**
- under 0.1% average idle cpu: **met (0.00% on linux and windows)**
- under 10 ms warm ipc latency: **met (0.18 ms linux / 0.07 ms windows)**
- under 10 mb idle daemon rss on linux: **close (11.5 mb on linux vps)**
- head-to-head comparison against pm2 with 1, 10, 100, and 1,000 processes: **not yet run** (requires installing/running pm2 under identical workload)

## reproduce

```powershell
# windows
cargo build --release -p plasma-cli
powershell -ExecutionPolicy Bypass -File .\scripts\benchmark.ps1 -PlasmaBin .\target\release\plasma.exe -Iterations 30
```

```sh
# linux / macos
cargo build --release -p plasma-cli
./scripts/benchmark.sh ./target/release/plasma 30
```
