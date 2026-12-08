# Diagnose service running but cron jobs never execute

Do not assume `systemctl active (running)` means jobs were loaded. The HTTP
control daemon can be healthy while its local SQLite cache contains zero jobs.

## 1. Check the exact systemd unit and logs

For a **user unit**:

```sh
systemctl --user status mvnxcron.service --no-pager
systemctl --user cat mvnxcron.service
journalctl --user -u mvnxcron.service -n 200 --no-pager
loginctl show-user "$USER" -p Linger
```

If `loginctl show-user "$USER" -p Linger` prints `Linger=no`, `systemd --user`
stops `mvnxcron.service` shortly after the last SSH/login session disconnects
(and restarts it when you log back in to inspect). Fix with:

```sh
sudo loginctl enable-linger "$USER"
```

For a **system unit** use `sudo systemctl` and `sudo journalctl` (without
`--user`). Do not include actual remote database passwords in shared logs.

Check `ExecStart` for `--data-dir`, `--local-db`, `--no-remote-sync`, and
`--max-parallel`. If `--log-file` is set, read that file too. If `--no-log` or
`--quiet` was configured, startup/dispatch diagnostics are disabled; reinstall
or adjust the service with logging enabled.

## 2. Inspect the running daemon's view

Run **as the same OS user that owns the service**, using the exact `--data-dir`
and `--local-db` from the unit:

```sh
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" status
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" sync --if-changed
```

`status` fields to inspect:

- `jobs` and `enabled`: `0` means no enabled cron work is cached locally.
- `remote_configured`: `false` means remote sync cannot initialize.
- `sync.last_error`: a non-empty error means scheduled catch-up remains paused
  until a successful first sync; on-time cached jobs can still run.
- `sync.last_success_ms`: expected after startup delay and the first sync.

If `status` cannot connect, verify the correct `--data-dir`, service account,
control port, and that the daemon is actually listening.

## 3. Inspect SQLite without changing any job or credential

Replace the path with `--local-db` from `ExecStart` (or the default path):

```sh
sqlite3 -readonly "$HOME/.local/state/mvnxcron/cache.sqlite3" \
  "SELECT COUNT(*) AS cached_jobs FROM jobs;"
sqlite3 -readonly "$HOME/.local/state/mvnxcron/cache.sqlite3" \
  "SELECT json_extract(doc, '$.name'), json_extract(doc, '$.enabled'), json_extract(doc, '$.cron'), json_extract(doc, '$.timezone') FROM jobs;"
sqlite3 -readonly "$HOME/.local/state/mvnxcron/cache.sqlite3" \
  "SELECT job_name, trigger, status, datetime(started_at_ms/1000,'unixepoch'), substr(message,1,180) FROM runs ORDER BY started_at_ms DESC LIMIT 20;"
```

- No cached jobs + remote sync failure: fix remote connection/permissions and
  synchronize before investigating the scheduler.
- Enabled jobs, no `cron` rows in `runs`: check schedule timezone, service logs,
  catch-up configuration, any prior run for the same slot, and concurrency.
- `cron` rows with `failed`: the scheduler is working; inspect each `message`
  for `command not found`, permissions, working directory, failed HTTP, etc.
- Existing `cron` rows for the same scheduled minute block duplicate dispatch,
  even after a previous failed or interrupted attempt, by design.

Cron expressions use **five fields** and each job's own IANA timezone, not
necessarily the host timezone. E.g. `0 5 * * *` + `UTC` means **12:00** in
Vietnam, while `Asia/Ho_Chi_Minh` means **05:00** Vietnam time.

## 4. Confirm the actual deployed binary

Changing the source ZIP does not update a running service. Compile/install the
new binary using the environment's Rust toolchain, then restart the same unit.
Check the binary path shown in `ExecStart`, especially if using mise shims.

```sh
cargo test --all-targets
cargo build --release
systemctl --user restart mvnxcron.service
```

For system units use `sudo systemctl restart mvnxcron.service`. If the unit
points at a mise shim, make sure the shim resolves to the rebuilt/install
version under the service account, not an older binary elsewhere on `PATH`.
