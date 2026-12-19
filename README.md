# plasma

lightweight, high-performance, modern process manager written in rust — designed as a drop-in replacement for pm2.

made by ryze ([github.com/snipe1337](https://github.com/snipe1337)) · [discord.gg/cse](https://discord.gg/cse) · [grave.lat](https://grave.lat)

---

## why plasma

- **single native executable** — no node.js runtime required to run plasma itself.
- **event-driven async architecture** — built on tokio with bounded queues and backpressure.
- **pm2 cli & config compatibility** — familiar commands (`start`, `stop`, `restart`, `reload`, `delete`, `list`, `logs`, `monit`, `scale`, `save`, `resurrect`, `startup`, `deploy`, `serve`, etc.) plus `.toml`, `.json`, `.json5`, `.yaml`, and `.config.js`/`.cjs`/`.mjs` ecosystem support.
- **built-in upgrades beyond pm2**:
  - native ratatui monitoring dashboard (`plasma monit` / `plasma top`) with live sparklines, search, sorting, themes, and interactive controls.
  - intelligent crash recovery: crash-loop detection, exponential backoff with jitter, crash history with last log lines, diagnostics explaining why a process restarted.
  - health checks: http/https, tcp, and custom command probes with grace period, retries, and auto-recovery.
  - built-in log rotation, gzip compression, retention limits, disk usage caps, rate limiting, regex filtering, colored levels, and chunked backward tailing for multi-gb log files.
  - resource limits: priority/nice, cpu affinity, linux cgroups v2 (`memory.max`, `cpu.max`), resource threshold alerts.
  - notifications: discord, slack, telegram, and generic http webhooks with cooldown and deduplication.
  - optional self-hosted web dashboard (`plasma web start`, disabled by default, localhost-only, bearer token auth, stripped env vars, live websocket).
  - safe non-destructive migration (`plasma import pm2 --dry-run`), `plasma export`, `plasma doctor`, `plasma benchmark`, `plasma history`, `plasma health`, `plasma cleanup`.
- **fixes concrete pm2 bugs**: exclusive daemon lockfile (no duplicate daemon race), scoped windows named pipes, generation-tracked exit handling (`#6142`, `#6178`), atomic per-app reload lock (`#6129`), anchored runtime detection (`#5990`), o(n) arg tokenizer (`#6075`), no `vm.runInThisContext` on json/dump files, exact null-device matching, per-process `kill_signal`, fixed `scale -N`, systemd `ExecStop` self-kill guard (`#5000`).

## install

### linux / macos (one-liner)
```bash
curl -fsSL https://raw.githubusercontent.com/snipe1337/plasma/main/scripts/install.sh | sh
```

### windows (powershell one-liner)
```powershell
irm https://raw.githubusercontent.com/snipe1337/plasma/main/scripts/install.ps1 | iex
```

### ubuntu / debian (`.deb`)
download `plasma_<ver>_amd64.deb` (or `arm64.deb`) from [github releases](https://github.com/snipe1337/plasma/releases/latest) and run:
```bash
sudo apt install ./plasma_*_amd64.deb
```

### scoop / homebrew / winget / aur
see [packaging/README.md](packaging/README.md) for manifests (every github release also attaches pre-rendered `plasma.scoop.json` and `plasma.rb` with real sha256 checksums).

### build from source
```bash
cargo build --release -p plasma-cli
```

## quick start

```bash
# build from source
cargo build --release --workspace

# start apps
plasma start app.js
plasma start main.py --name worker
plasma start ./server --instances 4
plasma start "npm run start"
plasma start plasma.toml
plasma start ecosystem.config.js --env production

# manage
plasma list
plasma status
plasma describe api
plasma restart api
plasma reload api
plasma stop api
plasma delete api
plasma scale api +2

# observe
plasma monit
plasma logs api --lines 50 --filter ERROR
plasma history
plasma health
plasma doctor
plasma benchmark

# persist
plasma save
plasma resurrect
plasma startup --print

# migrate from pm2 (non-destructive)
plasma import pm2 --dry-run
plasma import pm2 --dry-run --write-toml plasma.toml
plasma export toml -o backup.toml

# optional web dashboard (disabled by default)
plasma web start --bind 127.0.0.1 --port 9615 --token your-secret
plasma web stop
```

## real benchmarks

measured with `plasma benchmark` — see [docs/BENCHMARKS.md](docs/BENCHMARKS.md) for methodology and hardware:

| platform | binary size | daemon rss | idle cpu | warm ipc `ping` | warm ipc `list` |
|---|---|---|---|---|---|
| linux `x86_64` (ubuntu vps) | **8.7 mb** | **11.5 mb** | **0.00%** | **0.18 ms** (p95 0.22 ms) | **0.29 ms** (p95 0.33 ms) |
| windows `x86_64` | **7.73 mb** | **17.8 mb** (idle) | **0.00%** | **0.07 ms** (p95 0.10 ms) | **0.11 ms** (p95 0.20 ms) |

## architecture

```
plasma-core        domain types, state machine, backoff + jitter, crash-loop tracker, parsers
plasma-platform    os paths, exclusive locks, atomic io, pid fingerprinting, metrics, treekill, limits, interpreters, init scripts
plasma-config      toml/json/json5/yaml/pm2 ecosystem loader, env filter, interpolation, pm2 migration
plasma-ipc         framed async ipc (unix domain socket / scoped windows named pipe) + event streaming
plasma-logs        async log writer, rotation, gzip, retention, rate limit, tail reader, crash ring buffer
plasma-monitor     metrics history, health checks (http/https/tcp/cmd), webhook notifications
plasma-supervisor  process supervisor, reload locks, watcher, cron, static serve, atomic persistence
plasma-daemon      single-instance background daemon, ipc router, signals, programmatic client api
plasma-tui         ratatui live monitoring dashboard
plasma-web         optional localhost axum web dashboard
plasma-cli         `plasma` binary, pm2-compatible cli, completions, deploy, doctor, benchmark
```

see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete pm2 7.1.4 feature parity matrix.

## runtime-specific notes

- **node.js cluster mode**: plasma supports multi-instance scaling with `NODE_APP_INSTANCE` and `increment_var` across all runtimes (native binaries, python, go, rust, node, bun). on linux, native servers can share ports using `SO_REUSEPORT`. note that node.js's internal single-port round-robin IPC `cluster` master protocol is specific to the node.js runtime itself.
- **pm2 `.config.js`/`.cjs`/`.mjs` files**: parsed via an explicit `node` subprocess outputting json (json, json5, yaml, and toml files never invoke node or execute code).
- **pm2 `pmx`/keymetrics cloud & otel modules**: plasma intentionally ships with no mandatory cloud services or telemetry; external otel agents can be run alongside managed apps.
- **cgroups v2**: enforced on linux when `/sys/fs/cgroup/cgroup.controllers` is available and permitted; gracefully warns otherwise.

## shell completions

```bash
plasma completion bash > /etc/bash_completion.d/plasma
plasma completion zsh > "${fpath[1]}/_plasma"
plasma completion fish > ~/.config/fish/completions/plasma.fish
plasma completion powershell > plasma.ps1
```

## license & attribution

plasma is a clean-room rust reimplementation licensed under `AGPL-3.0-or-later`.
see [NOTICE.md](NOTICE.md) for original pm2 attribution and licensing details.

made by ryze ([github.com/snipe1337](https://github.com/snipe1337)) · [discord.gg/cse](https://discord.gg/cse) · [grave.lat](https://grave.lat)
