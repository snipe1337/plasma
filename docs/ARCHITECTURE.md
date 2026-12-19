# plasma feature parity & architecture

made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat

## feature parity matrix (pm2 7.1.4 -> plasma 0.1.0)

| area | pm2 source reference | plasma crate | status | notes |
|---|---|---|---|---|
| daemon startup, pid file, rpc/pub | `lib/Daemon.js`, `lib/Client.js`, `paths.js` | `plasma-daemon`, `plasma-ipc`, `plasma-platform` | done | single scoped socket/pipe + exclusive lockfile (fixes duplicate daemon race) |
| fork & cluster modes | `lib/God/ForkMode.js`, `lib/God/ClusterMode.js` | `plasma-supervisor` | partial | native fork + multi-instance `NODE_APP_INSTANCE`/`increment_var`; node's internal single-port round-robin ipc cluster shim documented |
| lifecycle state machine | `constants.js`, `lib/God.js`, `lib/God/ActionMethods.js` | `plasma-core`, `plasma-supervisor` | done | generation-tracked states (fixes #6142, #6178) |
| restart policies & backoff | `lib/God.js`, `lib/Worker.js` | `plasma-core`, `plasma-supervisor` | done | exp backoff + jitter, crash-loop detection, `stop_exit_codes`, fixed `created_at` bug |
| graceful shutdown & treekill | `lib/God/Methods.js`, `lib/TreeKill.js` | `plasma-platform`, `plasma-supervisor` | done | honors per-app `kill_signal`, `treekill` default true, native tree enum |
| graceful reload (`soft`/`hard`) | `lib/God/Reload.js` | `plasma-supervisor` | done | atomic per-app lock (fixes #6129) |
| memory-based restart | `lib/Worker.js` | `plasma-monitor`, `plasma-supervisor` | done | configurable poll interval, native rss reading |
| cron restart | `lib/Worker.js`, `lib/Common.js` | `plasma-supervisor` | done | event-driven tokio timers via `cron` crate |
| file watching | `lib/Watcher.js` | `plasma-supervisor` | done | `notify` crate, trailing debounce, clean teardown |
| env & `filter_env` | `lib/tools/pm2-config-keys.js`, `lib/Common.js` | `plasma-config` | done | strips ambient internal keys, `#6176`, `#6073`, `${VAR}` interpolation |
| interpreters & binary detect | `lib/API/interpreter.json`, `lib/tools/interpreter.js`, `isbinaryfile.js` | `plasma-platform` | done | anchored runtime check (#5990), python3 fallback, node typestrip, shebang support |
| ecosystems (toml/json/json5/yaml/js) | `lib/Common.js`, `lib/API/schema.json` | `plasma-config` | done | toml native + all 65 pm2 fields + safe json5 + opt-in js eval via node |
| stdio logging, json, timestamp | `lib/God/StdioLogger.js`, `lib/Utility.js` | `plasma-logs` | done | fixes `indexOf('NULL')` bug, rate limiting, crash ring buffer |
| log rotation & compression | `lib/templates/logrotate.d/pm2` | `plasma-logs` | done | built-in size rotation, gzip, retention, disk limits |
| log tail, filter, reloadLogs, flush | `lib/API/Log.js`, `lib/API/LogManagement.js` | `plasma-logs`, `plasma-cli` | done | chunked backward tail for huge files, regex filter, colored levels |
| save/resurrect/cleardump | `lib/API/Startup.js`, `lib/God/ActionMethods.js` | `plasma-supervisor`, `plasma-platform` | done | atomic write + `.bak` fallback, no `vm.runInThisContext` |
| startup/unstartup init scripts | `lib/API/Startup.js`, `lib/templates/init-scripts/*` | `plasma-platform` | done | systemd (+ execstop guard #5000), launchd, openrc, upstart, systemv, rcd, smf, windows |
| deploy | `lib/API/Deploy.js` | `plasma-cli` | done | git/ssh deploy workflow (`setup`, `update`, `revert`, `curr`, `prev`) |
| static serve | `lib/API/Serve.js` | `plasma-supervisor` | done | native rust axum static server, spa, ftp listing, basic auth |
| cli commands & flags | `lib/binaries/CLI.js`, `lib/API.js` | `plasma-cli` | done | pm2-compatible syntax + `--json` + shell completions |
| native tui dashboard | `lib/API/Dashboard.js`, `lib/API/Monit.js` | `plasma-tui` | done | ratatui, live graphs, logs, search/sort, themes, interactive actions |
| health checks (http/https/tcp/cmd) | (new in plasma) | `plasma-monitor` | done | readiness/liveness, grace period, auto-recovery |
| resource limits & cgroups v2 | (new in plasma) | `plasma-platform` | done | nice/priority, affinity, cpu/mem limits, cgroups v2 on linux |
| notifications | (new in plasma) | `plasma-monitor` | done | discord, slack, telegram, generic webhooks, cooldown/dedup |
| web dashboard | `lib/HttpInterface.js` (improved) | `plasma-web` | done | disabled by default, localhost, auth, live ws, env stripped |
| migration (`import pm2`/`export`) | (new in plasma) | `plasma-config`, `plasma-cli` | done | non-destructive dry-run import from pm2 dump/ecosystem |
| diagnostics (`doctor`/`benchmark`/`history`/`health`/`cleanup`) | (new in plasma) | `plasma-cli` | done | real measured stats, redacted secrets |

## crate layout

```
plasma/
  crates/
    plasma-core/        types, state machine, restart/backoff, parsers, errors
    plasma-platform/    os paths, locks, atomic io, pid fingerprint, metrics, treekill, limits, interpreters, init scripts
    plasma-config/      toml/json/json5/yaml/js ecosystem, validation, env filter, interpolation, pm2 import/export
    plasma-ipc/         framed async ipc protocol (unix socket / windows named pipe) + event stream
    plasma-logs/        async writer, rotation, gzip, rate limit, tail reader, regex/level filter, crash ring buffer
    plasma-monitor/     metrics history, thresholds, health checks (http/https/tcp/cmd), notifications
    plasma-supervisor/  process manager, fork/cluster, reload, watcher, cron, static serve, persistence
    plasma-daemon/      single-instance daemon host, ipc router, signals, lifecycle, client library
    plasma-tui/         ratatui live monitoring dashboard
    plasma-web/         optional localhost axum web dashboard (disabled by default)
    plasma-cli/         `plasma` binary, pm2-compatible cli, completions, doctor, deploy, benchmark
```

## key pm2 bugs fixed in plasma

1. duplicate daemon race (missing lockfile) -> exclusive advisory lockfile in `plasma-platform`.
2. windows global pipe collision (`\\.\pipe\rpc.sock`) -> `PLASMA_HOME`-scoped pipe name hash.
3. `vm.runInThisContext` on json/dump files -> strict serde parsing.
4. `pm2_env.kill_signal` ignored -> per-process `kill_signal` honored.
5. `treekill !== true` treating undefined as false -> defaults to `true`.
6. `created_at = null` disabling `unstable_restarts` after overlimit -> explicit crash-loop & overlimit state.
7. `watchers.splice` on object -> typed `HashMap<u64, WatcherHandle>`.
8. `restartProcessId` on `waiting restart` leaking timer -> cancels pending restart task handle.
9. `file.indexOf('NULL')` disabling logs matching substring -> exact device path matching.
10. `scale -N` passing single object instead of slice -> typed `Vec<u64>`.
11. `reload` `_old_<id>` collision (#6129) -> atomic per-app reload lock token.
12. stale exit event restarting new gen (#6142) -> monotonic `generation: u64` check.
13. late ready flipping `stopping` to `online` (#6178) -> strict status transition guard.
14. `bun` substring matching `/home/ubuntu` (#5990) -> anchored basename check.
15. `args` ReDoS (#6075) -> O(n) state-machine tokenizer.
16. prototype pollution in config keys (#6089) -> rejected key segments.
17. `HttpInterface` binding `0.0.0.0` leaking env vars -> localhost default, auth, env stripped.
18. `systemd` `ExecStop` self-kill on `update` (#5000) -> `INVOCATION_ID` / cgroup guard.
