# changelog

made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat

## 0.1.0

- initial clean-room rust reimplementation of pm2 as an 11-crate workspace.
- full core process lifecycle supervision with generation tracking and atomic reload locks.
- exclusive daemon lockfile and scoped unix socket / windows named pipe ipc.
- toml, json, json5, yaml, and pm2 ecosystem js/cjs/mjs config compatibility.
- built-in log rotation, gzip compression, retention, rate limiting, regex filtering, and chunked backward tailing.
- health checks (http/https, tcp, command), crash-loop detection, jittered exponential backoff, resource limits (priority, affinity, linux cgroups v2), webhook notifications (discord, slack, telegram, generic).
- interactive ratatui dashboard (`plasma monit` / `plasma top`).
- optional localhost-only axum web dashboard (`plasma web start`, disabled by default).
- native rust static file server (`plasma serve`).
- non-destructive pm2 migration (`plasma import pm2`), `plasma export`, `plasma doctor`, `plasma benchmark`, `plasma history`, `plasma health`, `plasma cleanup`.
- cross-platform startup script generation (systemd + execstop guard, launchd, openrc, upstart, systemv, rcd, rcd-openbsd, smf, windows).
