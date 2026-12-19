# migrating from pm2 to plasma

made by ryze (github.com/snipe1337) · discord.gg/cse · https://grave.lat

## 1. inspect your existing pm2 processes (non-destructive)

`plasma import pm2 --dry-run` reads `~/.pm2/dump.pm2` (or `$PM2_HOME/dump.pm2`) without stopping pm2 processes or modifying any pm2 files.

```bash
plasma import pm2 --dry-run
```

## 2. convert to native `plasma.toml`

```bash
plasma import pm2 --dry-run --write-toml plasma.toml
```

review the generated `plasma.toml` and any warnings (for example missing scripts or pm2-only tracing flags).

## 3. run plasma side-by-side

plasma uses `~/.plasma` (`$PLASMA_HOME`) and its own scoped ipc socket/pipe, so it will not collide with pm2.

```bash
plasma start plasma.toml
plasma list
plasma doctor
```

## 4. command mapping

| pm2 command | plasma command |
|---|---|
| `pm2 start app.js` | `plasma start app.js` |
| `pm2 start ecosystem.config.js` | `plasma start ecosystem.config.js` |
| `pm2 ls` / `pm2 status` | `plasma ls` / `plasma status` |
| `pm2 monit` | `plasma monit` |
| `pm2 logs api --lines 50` | `plasma logs api --lines 50` |
| `pm2 reload all` | `plasma reload all` |
| `pm2 scale api +2` | `plasma scale api +2` |
| `pm2 save` / `pm2 resurrect` | `plasma save` / `plasma resurrect` |
| `pm2 startup` / `pm2 unstartup` | `plasma startup` / `plasma unstartup` |
| `pm2 deploy` | `plasma deploy` |
| `pm2 serve ./dist 8080 --spa` | `plasma serve ./dist 8080 --spa` |
| `pm2 kill` | `plasma kill` |
