# mvnxcron

**Local-first cron scheduling with a remote configuration source, private SQLite execution history, and a responsive administrative CMS.**

Repository: `github.com/manhavn/mvnxcron` · Executable: `mvnxcron` · Default CMS: `http://127.0.0.1:57321`

> **Release status: source distribution, v0.1.5.** Run `sh scripts/check.sh` and the provider-specific integration tests before deploying. See [Known limitations](#known-limitations) for important operational boundaries.

## Features

- **Automatic startup:** install at login or boot using systemd, Alpine OpenRC, macOS launchd or Windows Task Scheduler. System services require a named unprivileged account. **Remote DB credentials never appear in the startup command line.**
- **Always-available CLI control:** local, authenticated control endpoint lets `mvnxcron status`, `sync`, `backup`, `restore`, `admin token`, and `admin logout` work while the scheduler runs in another process. A per-data-directory exclusive lock prevents concurrent daemons.
- **Two-database design:** remote **configuration** is authoritative; local SQLite **execution** and run history are authoritative. Local jobs are available immediately on startup; remote revision checks start after 30 seconds and repeat every 300 seconds. Jobs are downloaded only when their remote revision changes (or a forced sync is requested). Missed-run recovery starts no earlier than 30 seconds after startup **and** 10 seconds after the first **successful** remote sync. After sync, only jobs still enabled with `Run missed schedule` on can be recovered. A failed sync leaves catch-up paused until a later successful attempt; with `--no-remote-sync`, only the 30-second startup minimum applies.
- **Six remote providers:** PostgreSQL, MySQL, SQLite file, libSQL/Turso, MongoDB, Firebase Realtime Database (REST). Adapter data is stored as one versioned configuration snapshot, protected by compare-and-swap or Firebase ETag.
- **CMS:** offline-capable embedded assets (no CDN), mobile-responsive Overview / Jobs / Activity / Settings; add, edit, delete, enable/disable, run-now, clear/delete execution history, backup/restore, force sync.
- **Tasks:** shell commands, HTTP API calls, native executable + argument array. Each job has a five-field cron expression, IANA timezone, enabled flag, catch-up policy, attempt timeout, and configurable retries (default **1 retry after the initial attempt**, up to 20 retries).
- **History:** local SQLite stores run ID, scheduled cycle, trigger, status, number of attempts, timestamps, duration, truncated stdout/stderr or HTTP response, and terminal failures. Config changes do **not** push run history to remote.
- **Exclusive admin token:** `mvnxcron admin token` creates a new cryptographically random bearer token **in daemon RAM**, revoking the previous one. CMS stores it only in an in-memory JavaScript variable. Logging out or refreshing/reopening the page drops browser access. Restarting the daemon also invalidates the token.
- **Portable backups:** JSON containing jobs, not DB URLs, authentication material, control keys, or execution history. Restores overwrite the target remote configuration and then update local SQLite. **Protect backups carefully:** job definitions may themselves contain HTTP Authorization headers, API keys, URLs with credentials, or shell script secrets even though the remote database connection and the CLI control secret are excluded.

## 1. Install Rust and build locally

Requires Rust toolchain, a C compiler, pkg-config/platform-specific linkers as needed, and network access to crates.io when building for the first time.

```sh
# Install Rust via https://rustup.rs, then:
cd mvnxcron
cargo build --release
cargo test --all-targets
./target/release/mvnxcron --help

# Optional: place the binary on PATH manually
install -m 755 target/release/mvnxcron "$HOME/.local/bin/mvnxcron"
```

All help text, error messages, web labels, and source documentation are in English.

## 2. Remote configuration (choose ONE provider)

All remote credentials reside in `<data-dir>/remote.secret.json`, created privately (`0600` on Unix; Windows uses the user's profile directory ACL). **Never pass DB passwords in process arguments in production**.

You can configure the remote database in **four ways**:

1. **Via stdin JSON (recommended for production):**
   ```sh
   mkdir -p "$HOME/.config"
   umask 077
   cp examples/remote-sqlite.json "$HOME/.config/mvnxcron-remote.json"
   chmod 600 "$HOME/.config/mvnxcron-remote.json"
   ${EDITOR:-vi} "$HOME/.config/mvnxcron-remote.json"

   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --from-stdin < "$HOME/.config/mvnxcron-remote.json"
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" remote show
   rm -f "$HOME/.config/mvnxcron-remote.json"
   ```
2. **Via private JSON file (`--file`):**
   ```sh
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --file examples/remote-postgres.json
   ```
3. **Via direct CLI flags (convenient for local dev/testing; avoid secrets on shared hosts):**
   ```sh
   # SQLite remote file
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider sqlite --url "sqlite://$HOME/.local/state/mvnxcron/remote-dev.sqlite3"

   # PostgreSQL
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider postgres --url "postgres://DB_USER:DB_PASSWORD@db.example.com:5432/mvnxcron?sslmode=require"

   # MySQL
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider mysql --url "mysql://DB_USER:DB_PASSWORD@db.example.com:3306/mvnxcron"

   # libSQL / Turso
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider libsql --url "libsql://YOUR_DATABASE.turso.io" --token "REPLACE_WITH_LIBSQL_AUTH_TOKEN"

   # MongoDB
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider mongo --url "mongodb+srv://DB_USER:DB_PASSWORD@cluster.example.mongodb.net/?retryWrites=true&w=majority" --database mvnxcron

   # Firebase Realtime Database
   mvnxcron --data-dir "$HOME/.local/state/mvnxcron" \
     remote set --provider firebase --url "https://YOUR_PROJECT-default-rtdb.asia-southeast1.firebasedatabase.app" \
     --token "REPLACE_WITH_TOKEN" --namespace mvnxcron
   ```
4. **Via environment variables (`MVNXCRON_REMOTE_*`) or inline on `run`:** see [`examples/env.example`](examples/env.example) and `--remote-file` / `--remote-provider` under `mvnxcron run --help`.

Manage saved remote metadata:

```sh
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" remote show
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" remote clear
```

Remote templates under [`examples/`](examples/) for all six providers:

| Provider | JSON `provider` | Connection example | Additional fields |
|---|---|---|---|
| SQLite remote file | `sqlite` | `sqlite:///absolute/path/remote.sqlite3` | none |
| PostgreSQL | `postgres` | `postgres://user:password@host:5432/db?sslmode=require` | none |
| MySQL | `mysql` | `mysql://user:password@host:3306/db` | none |
| libSQL/Turso | `libsql` | `libsql://db-org.turso.io` | `token` = libSQL auth token |
| MongoDB | `mongo` | `mongodb+srv://user:password@host/` | `database` = logical DB name |
| Firebase Realtime Database | `firebase` | `https://project-default-rtdb.region.firebasedatabase.app` | `token` = valid Firebase ID/OAuth bearer token; `namespace` = path |

**Firebase:** tokens issued by Firebase Authentication/OAuth expire; this version does not implement refresh tokens. Use an actively managed token with appropriate Realtime Database rules, and update your private config when the bearer token expires. Do not use a public-write database. **SQL databases**: use TLS and a least-privilege database account with `CREATE TABLE`, `SELECT`, `INSERT`, and `UPDATE` privileges on the `mvnx_state` table.

Remote writes are permitted only from CMS configuration mutation or restore operations. A schema table/collection may be initialized by the database adapter, but ordinary daemon polls do not modify job content or its revision. Every configuration edit changes `revision` and `updated_at_ms` on remote. Polls retrieve only revision metadata and avoid downloading the complete payload if the revision and remote identity match local metadata.

## 3. Start locally, logging, and CLI control

**Full foreground command with all paths, database, runtime, and logging flags (copy, change values, run):**

```sh
mvnxcron \
  --data-dir "$HOME/.local/state/mvnxcron" \
  --local-db "$HOME/.local/state/mvnxcron/cache.sqlite3" \
  --log-level info \
  --log-format compact \
  --log-file "$HOME/.local/state/mvnxcron/daemon.log" \
  run \
  --bind 127.0.0.1 \
  --port 57321 \
  --remote-check-secs 300 \
  --initial-sync-delay-secs 30 \
  --max-parallel 4
```

**Other useful `run` variants:**

```sh
# Verbose debug logs to stderr without ANSI color
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" --log-level debug --log-format pretty --no-color run

# Cache-only / offline mode (disable periodic background remote polling)
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" run --no-remote-sync

# Save remote config from a file and start in one command
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" run --remote-file examples/remote-sqlite.json
```

### Turn off CLI / daemon logs

```sh
# Disable all tracing/CLI logs (--no-log or --log-level off)
mvnxcron --no-log status
mvnxcron --log-level off run

# Disable all logs AND suppress non-essential confirmation messages (-q / --quiet)
mvnxcron --quiet sync
mvnxcron -q backup --out "$HOME/mvnxcron-jobs.json"
```

In a **second terminal**:

```sh
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" status
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" admin token
# Open http://127.0.0.1:57321 in your browser and paste the token.
# A second 'admin token' immediately invalidates the first.
```

The browser **does not** persist the token to cookies, localStorage, sessionStorage, or URLs. This means refreshing the CMS page requires obtaining and pasting the token again. If you log out inside CMS, the daemon revokes the active token. If you lose the token, generate a fresh one from CLI.

### Copyable control commands (while the daemon remains running)

```sh
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" --no-log status
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" --control-port 57321 --control-timeout-secs 15 status
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" --no-log admin token
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" --quiet admin logout
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" sync
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" sync --if-changed
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" backup --out "$HOME/mvnxcron-jobs.json"
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" restore --file "$HOME/mvnxcron-jobs.json"
mvnxcron --help
mvnxcron run --help
mvnxcron remote set --help
mvnxcron service install --help
mvnxcron service logs --help
mvnxcron sync --help
```

### Full CLI & Environment Variables Reference

See [`examples/env.example`](examples/env.example) for a copyable environment file.

| Flag | Subcommand | Env var | Default | Purpose |
|---|---|---|---|---|
| `--data-dir <DIR>` | Global | `MVNXCRON_DATA_DIR` | `~/.local/state/mvnxcron` | Private state directory (`remote.secret.json`, `control.secret`, `port`, `daemon.lock`). |
| `--local-db <FILE>` | Global | `MVNXCRON_LOCAL_DB` | `<data-dir>/cache.sqlite3` | Override local SQLite cache & run history database file path. |
| `--log-level <LEVEL>` | Global | `MVNXCRON_LOG_LEVEL` | `info` (via `RUST_LOG`) | `off`, `error`, `warn`, `info`, `debug`, `trace`. |
| `--no-log` | Global | `MVNXCRON_NO_LOG` | `false` | Disable all CLI and daemon tracing logs. |
| `-q`, `--quiet` | Global | `MVNXCRON_QUIET` | `false` | Disable all logs and suppress non-essential CLI confirmation output. |
| `--log-format <FORMAT>` | Global | `MVNXCRON_LOG_FORMAT` | `compact` | `compact`, `full`, or `pretty`. |
| `--log-file <FILE>` | Global | `MVNXCRON_LOG_FILE` | stderr | Append logs to `FILE` (`0600` on Unix) instead of stderr. |
| `--no-color` | Global | `MVNXCRON_NO_COLOR` | `false` | Disable ANSI colors in stderr logs. |
| `--control-port <PORT>` | Global | `MVNXCRON_CONTROL_PORT` | `<data-dir>/port` | Override loopback daemon port for CLI control commands. |
| `--control-timeout-secs <SECS>` | Global | `MVNXCRON_CONTROL_TIMEOUT_SECS` | `30` | HTTP timeout for CLI control calls. |
| `--bind <IP>` | `run` / `service install` | `MVNXCRON_BIND` | `127.0.0.1` | CMS bind IP address. |
| `--port <PORT>` | `run` / `service install` | `MVNXCRON_PORT` | `57321` | CMS five-digit TCP port (`10000..65535`). |
| `--remote-check-secs <SECS>` | `run` / `service install` | `MVNXCRON_REMOTE_CHECK_SECS` | `300` | Remote revision poll interval (minimum `30`). |
| `--initial-sync-delay-secs <SECS>` | `run` / `service install` | `MVNXCRON_INITIAL_SYNC_DELAY_SECS` | `30` | Delay before first remote sync after startup. |
| `--max-parallel <N>` | `run` / `service install` | `MVNXCRON_MAX_PARALLEL` | `4` | Max concurrent job executions (`1..64`). |
| `--no-remote-sync` | `run` / `service install` | `MVNXCRON_NO_REMOTE_SYNC` | `false` | Disable background remote polling; rely on cache & manual `sync`. |
| `--remote-file <FILE>` | `run` / `service install` | `MVNXCRON_REMOTE_FILE` | — | Load & save remote JSON config before starting (not stored in the service definition). |
| `--remote-provider <P>` / `--remote-url <U>` / `--remote-token <T>` / `--remote-database <D>` / `--remote-namespace <N>` | `run` / `service install` | `MVNXCRON_REMOTE_*` | `namespace=mvnxcron` | Save inline remote DB config before starting (user units only for `service install`; never written into `ExecStart`). |
| `--from-stdin` / `--file <FILE>` / `--provider <P>` / `--url <U>` / `--token <T>` / `--database <D>` / `--namespace <N>` | `remote set` | `MVNXCRON_REMOTE_*` | `namespace=mvnxcron` | Save remote DB credentials privately in `<data-dir>/remote.secret.json`. |
| `--if-changed` | `sync` | — | `false` | Pull from remote only when remote revision or identity changed. |
| `--system`, `--service-user <USER>` | `service install` | — | user service | Install at boot (requires explicit `--data-dir` + `--service-user`). |
| `--system`, `-f`/`--follow`, `-n`/`--lines <N>` | `service logs` | — | `100` lines | Read the systemd journal or daemon log file. |
| `--system`, `--purge`, `--yes` | `uninstall` | — | — | Remove the service. System purge also deletes the verified installer-created account. |

**Remote administration from another computer:** leave `--bind 127.0.0.1` and use an SSH tunnel (recommended):

```sh
ssh -N -L 57321:127.0.0.1:57321 user@YOUR_SERVER
# Open http://127.0.0.1:57321 on your laptop.
# Run 'mvnxcron admin token' in an SSH terminal on the remote server.
```

Avoid exposing a plaintext admin interface directly to the internet. If you bind to `0.0.0.0`, place the CMS behind TLS, authentication and firewall rules.

## 4. Automatic startup at login or boot

Install the executable in a stable location first. The installer starts it immediately; reinstall to change flags or the executable path. Use a separate data directory **and port** for each simultaneous instance. There is one registration per scope (one per user, one per machine).

| OS | `service install` | `service install --system --service-user USER` |
|---|---|---|
| Linux with systemd | User unit, with lingering when permitted | System unit |
| Alpine Linux | OpenRC user `default` runlevel | OpenRC system `default` runlevel |
| macOS | LaunchAgent at GUI login | LaunchDaemon at boot |
| Windows | Task at the current user's logon | Task at boot, without interactive login |

```sh
mvnxcron service install
mvnxcron service status
mvnxcron service logs -n 100 --follow
mvnxcron service stop
mvnxcron service start
mvnxcron service restart
mvnxcron service remove
```

For boot services, use an elevated terminal and add `--system` to each management command. Before installation create a private `--data-dir` owned and writable by the service account, grant it access to the executable, and configure any remote as that account using `remote set`. Do not pass remote overrides to system installation. User installs accept `--remote-file`. Use absolute paths for tasks and SQLite remote files; login shells and their environment are not loaded by these managers.

Outside systemd the running executable is registered directly and logs default to `<data-dir>/daemon.log`. Repeat `--data-dir` for custom locations and system logs, or `--log-file` for a custom log (also overrides `journalctl` on systemd). Disabling logging does not create a log file. `service status` reports the manager's state; `mvnxcron status` checks the running daemon via its data directory.

### Alpine Linux (OpenRC)

Use a Linux **musl** binary. For user mode, Alpine 3.22+ needs `XDG_RUNTIME_DIR` and an [OpenRC user session](https://wiki.alpinelinux.org/wiki/OpenRC_User_Services) that enters `default` at login. If the session does not already start this runlevel, run `openrc -U default` in your login startup file. Do not use sudo for user mode. The installer registers `~/.config/rc/init.d/mvnxcron` (or `$XDG_CONFIG_HOME/rc/init.d/mvnxcron`) with `rc-update -U`.

```sh
mvnxcron service install
rc-status -U

# Alternatively, as root with an existing non-root account and private directory:
/usr/local/bin/mvnxcron --data-dir /var/lib/mvnxcron service install --system --service-user runner
```

The Alpine helpers `scripts/xcron-alpine-install.sh` and `scripts/xcron-alpine-install-system.sh` additionally configure a SQLite remote by default. Run the system install and uninstall scripts as root; both install Bash automatically with `apk add --no-cache bash` if missing. The system installer can provision the `mvnxcron` account and copy the executable. User scripts need only `/bin/sh`. Use the matching `xcron-alpine-uninstall.sh` or `xcron-alpine-uninstall-system.sh` to remove a helper installation. When jobs must run as root (for example scripts and backups under `/root`), `scripts/xcron-alpine-install-root.sh` installs a supervised OpenRC service that runs as root from root's private `~/.local/state/mvnxcron`, and `scripts/xcron-alpine-uninstall-root.sh` removes it. Stop an older `nohup` installation with the user uninstall helper before migrating, without `--purge`.

### macOS (launchd)

Run `mvnxcron service install` from the logged-in GUI account, without sudo. The agent lives in `~/Library/LaunchAgents/`. For boot without login, use a LaunchDaemon in `/Library/LaunchDaemons/` instead:

```sh
sudo /usr/local/bin/mvnxcron --data-dir /var/lib/mvnxcron service install --system --service-user runner
sudo mvnxcron --data-dir /var/lib/mvnxcron service logs --system
```

Both use label `com.github.manhavn.mvnxcron`. Stop unloads the job until start or the next login/boot; remove also deletes its plist.

### Windows (Task Scheduler)

Use 64-bit Windows PowerShell 5.1. The user task `mvnxcron-<SID>` uses the interactive token and defaults to `%LOCALAPPDATA%\mvnxcron`. For the boot task `mvnxcron-system`, use an elevated terminal, the LocalAccounts module and a dedicated enabled **local standard account** (not an administrator, built-in or domain account). Grant “Log on as a batch job” and restrict the directory ACLs to the service account and administrators. S4U does not store a password and cannot access EFS files or use Windows network credentials. Use local paths without `%variables%` or `$(ArgN)` substitutions.

```powershell
mvnxcron.exe service install

# Alternative, elevated, after provisioning the account and private directory:
mvnxcron.exe --data-dir C:\ProgramData\mvnxcron service install --system --service-user runner
mvnxcron.exe service status --system
mvnxcron.exe --data-dir C:\ProgramData\mvnxcron service logs --system
mvnxcron.exe service remove --system
```

### macOS and Windows helper scripts

Keep the scripts together in `scripts/`. Install the native executable first, on `PATH` or at `MVNXCRON_BIN`; the scripts register that installation, not a private copy. Choose one scope or use separate ports and data directories.

Like Alpine, the **system install scripts create the local `mvnxcron` account on first install if missing**. They reuse existing accounts without resetting passwords or changing group memberships. Custom accounts (`--service-user runner` / `-ServiceUser runner`) must already exist. Ensure the executable and its parent directories are accessible to the service account. A deleted account behind an existing registration must be recovered manually.

- macOS creates a non-root service account with password login disabled, `/usr/bin/false` as its shell and `/var/empty` as its home.
- Windows creates a local standard account with a random, non-expiring password that the script does not print or save. Task Scheduler uses S4U. If organizational policy restricts [Log on as a batch job](https://learn.microsoft.com/en-us/windows/security/threat-protection/security-policy-settings/log-on-as-a-batch-job), the administrator must allow this account.

```sh
# macOS: GUI login, current user
./scripts/xcron-macos-install.sh
./scripts/xcron-macos-uninstall.sh

# macOS: boot, create or reuse mvnxcron
sudo ./scripts/xcron-macos-install-system.sh
sudo ./scripts/xcron-macos-uninstall-system.sh

# macOS: boot, run jobs as root from root's state directory
sudo ./scripts/xcron-macos-install-root.sh
sudo ./scripts/xcron-macos-uninstall-root.sh
```

```powershell
# Windows: current user's logon
.\scripts\xcron-windows-install.ps1
.\scripts\xcron-windows-uninstall.ps1

# Windows: boot, elevated 64-bit PowerShell
.\scripts\xcron-windows-install-system.ps1
.\scripts\xcron-windows-uninstall-system.ps1

# Windows: boot as SYSTEM, elevated 64-bit PowerShell
.\scripts\xcron-windows-install-root.ps1
.\scripts\xcron-windows-uninstall-root.ps1
```

- The `*-root` helpers create no OS account. They run a root LaunchDaemon without `UserName` on macOS (default state `/var/root/.local/state/mvnxcron`) and the `mvnxcron-root` boot task as **SYSTEM** on Windows (default state `%ProgramData%\mvnxcron-root`). Use them when jobs require root or system privileges.
- `--data-dir` / `-DataDir` selects a dedicated absolute path. User mode uses the normal CLI default. System mode defaults to `/Library/Application Support/mvnxcron` or `%ProgramData%\mvnxcron`. Windows restricts directory permissions to the running account, Administrators and SYSTEM.
- `--remote-file` / `-RemoteFile` is optional. Without it, the scripts accept the `MVNXCRON_REMOTE_*` environment variables, keep an existing remote unless explicitly overridden, or create a SQLite remote on first install. Set `MVNXCRON_REMOTE_PROVIDER=none` for offline mode. Other CLI settings such as `MVNXCRON_PORT` also apply. `sudo` can filter environment variables; prefer a private JSON file for system setup.
- Uninstall keeps data, account and binary by default. `--purge` / `-Purge` deletes the registered state, **including any SQLite remote inside it**, and the installer-created system account if verified. Purge requires a recognized directory named `mvnxcron` (or `mvnxcron-root` for the Windows root task). Use `--help` / `-Help` for options.

### Linux with systemd

```sh
mvnxcron \
  --data-dir "$HOME/.local/state/mvnxcron" \
  --local-db "$HOME/.local/state/mvnxcron/cache.sqlite3" \
  --log-level info \
  --log-file "$HOME/.local/state/mvnxcron/daemon.log" \
  service install \
  --bind 127.0.0.1 \
  --port 57321 \
  --remote-check-secs 300 \
  --initial-sync-delay-secs 30 \
  --max-parallel 4

systemctl --user enable --now mvnxcron.service
systemctl --user status mvnxcron.service
journalctl --user -u mvnxcron.service -f

mvnxcron --data-dir "$HOME/.local/state/mvnxcron" service status
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" service logs -n 100 --follow
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" service restart
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" service stop
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" service start
```

User systemd units are enabled for the user session. To keep them running after logout and start them at **OS boot even without logging in**, lingering must be enabled. `mvnxcron service install` automatically checks `loginctl show-user` and attempts `loginctl enable-linger` (or prints a warning with the command below if elevated privileges are required):

```sh
sudo loginctl enable-linger "$USER"
```

Helper scripts for quick non-interactive setup and teardown of a user service are also provided in [`scripts/xcron-gnu-install.sh`](scripts/xcron-gnu-install.sh) and [`scripts/xcron-gnu-uninstall.sh`](scripts/xcron-gnu-uninstall.sh). Both `xcron-gnu-install.sh` and `xcron-gnu-install-system.sh` support `--remote-file <FILE>`, all remote providers via `MVNXCRON_REMOTE_PROVIDER` / `MVNXCRON_REMOTE_URL` / `MVNXCRON_REMOTE_TOKEN` / `MVNXCRON_REMOTE_DATABASE` (required for `mongo`, including Firestore MongoDB compatibility) / `MVNXCRON_REMOTE_NAMESPACE`, and offline mode (`MVNXCRON_REMOTE_PROVIDER=none MVNXCRON_NO_REMOTE_SYNC=true`).

```sh
./scripts/xcron-gnu-install.sh --remote-file examples/remote-mongo.json
MVNXCRON_REMOTE_PROVIDER=none MVNXCRON_NO_REMOTE_SYNC=true ./scripts/xcron-gnu-install.sh
```

A generated unit is at `~/.config/systemd/user/mvnxcron.service`. The `ExecStart` line includes all supplied runtime flags, **never** DB connection data. A mise shim at `~/.local/share/mise/shims/mvnxcron` wins over a normal PATH binary if it exists.

### System-wide boot service with a non-root account

First, configure the remote and private data directory as the intended account. Then use an explicit binary path (such as the account's mise shim) with `sudo`:

```sh
# Replace 'ubuntu' with your dedicated unprivileged service account.
# Run remote set as ubuntu BEFORE installing this unit.
sudo /home/ubuntu/.local/share/mise/shims/mvnxcron \
  --data-dir /home/ubuntu/.local/state/mvnxcron \
  service install --system --service-user ubuntu \
  --bind 127.0.0.1 --port 57321 \
  --remote-check-secs 300 --initial-sync-delay-secs 30 --max-parallel 4

sudo systemctl enable --now mvnxcron.service
sudo systemctl status mvnxcron.service
sudo journalctl -u mvnxcron.service -f
```

The installer will **refuse a system service without `--service-user` or an explicit `--data-dir`**, and will refuse `--service-user root`. The service account must already have permission to read/write its private data directory and to run the intended shell and app jobs. Do not store secrets in the unit itself.

The [systemd install helper](scripts/xcron-gnu-install-system.sh) creates a `mvnxcron` system user and group if missing on first install, with home `/var/lib/mvnxcron`, a `nologin` shell and default state in `/var/lib/mvnxcron/.local/state/mvnxcron`. It does not use the invoking sudo user as the service account. Install the executable in a location accessible to the account, e.g. `/usr/local/bin/mvnxcron`. The helper uses `runuser` to configure private state.

Reinstall and [uninstall](scripts/xcron-gnu-uninstall-system.sh) reuse the unit's `User=` account. Other named accounts must exist. Ordinary uninstall keeps the account and group; `--purge` removes the installer-created account and its private group after deleting state. Repeat any custom `--data-dir` when reinstalling or purging.

```sh
sudo ./scripts/xcron-gnu-install-system.sh
sudo ./scripts/xcron-gnu-uninstall-system.sh

# Alternatively, use an existing account:
sudo ./scripts/xcron-gnu-install-system.sh --service-user ubuntu --remote-file examples/remote-mongo.json
MVNXCRON_REMOTE_PROVIDER=none MVNXCRON_NO_REMOTE_SYNC=true sudo --preserve-env=MVNXCRON_REMOTE_PROVIDER,MVNXCRON_NO_REMOTE_SYNC ./scripts/xcron-gnu-install-system.sh --service-user ubuntu
sudo ./scripts/xcron-gnu-uninstall-system.sh --service-user ubuntu
```

### Root-run boot service (Linux with systemd)

When jobs must run as root (for example scripts and backups under `/root`), use the root helper instead of a non-root account. It copies the executable to `/usr/local/libexec/mvnxcron/mvnxcron`, writes a `mvnxcron.service` unit without `User=`, and uses root's private `~/.local/state/mvnxcron` by default:

```sh
sudo ./scripts/xcron-gnu-install-root.sh
sudo ./scripts/xcron-gnu-uninstall-root.sh
# With a custom state directory:
sudo ./scripts/xcron-gnu-install-root.sh --data-dir /root/state/mvnxcron
sudo ./scripts/xcron-gnu-uninstall-root.sh --data-dir /root/state/mvnxcron --purge
```

The CLI still refuses `service install --system --service-user root`; the root helpers write the native service definition directly and store remote credentials with `remote set` (stdin/environment, never in unit arguments). The Alpine, macOS and Windows root helpers follow the same pattern.

## 5. Scheduling, missed runs, retries, and history

The scheduler accepts **standard five-field cron expressions**, not seconds or year fields:

| Expression | Meaning |
|---|---|
| `0 5 * * *` | Every day at 05:00 in job timezone |
| `*/5 * * * *` | Every five minutes |
| `30 9 * * 1-5` | Weekdays at 09:30 |
| `0 0 1 * *` | First day of the month at midnight |

For each job, local SQLite has a unique execution record keyed by job ID, scheduled minute and trigger. If a record already exists (success or terminal failure), its scheduled cycle is not repeated. A manual `Run now` uses a separate trigger and can be executed regardless of the enabled setting.

**Missed-run recovery (`catch_up=true`, CMS: Run missed schedule):** The scheduler checks missed schedules every 5 seconds, but recovery becomes eligible only when **at least 30 seconds have passed since daemon startup AND at least 10 seconds have passed since the first successful remote sync finished**. If remote sync fails, recovery waits until a retry succeeds, to avoid running a job which the remote has already disabled or deleted. At the time of dispatch, the job is checked again against SQLite: it must still exist, be enabled, and have the same configuration. With `--no-remote-sync`, recovery starts after the initial 30-second minimum without waiting for a sync. If that cycle has not been claimed in local SQLite, it runs once (including jobs newly configured **after** their scheduled time). Example: a daily 05:00 job configured at 07:00 can run for today's 05:00 cycle after the startup check. A job created today **before** 05:00 does not retrospectively run yesterday's cycle. For newly created jobs, a missed slot must belong to the same local calendar period as creation (hourly, daily, weekly, monthly, or annual, as implied by its cron fields). Older jobs can recover their latest missed slot even after multiple days offline. These startup and post-sync delays apply to recovery only: on-time jobs can run immediately, and jobs created after startup are eligible on subsequent 5-second checks once recovery is enabled. This is **latest-cycle catch-up, not unbounded replay**. Existing SQLite run records prevent re-execution of successful, failed, interrupted, or running scheduled cycles; execution does not rewrite the remote database.

**Default `catch_up=false`:** only execute when the latest scheduled minute is at most 59 seconds old; otherwise wait for the next scheduled cycle. **DST behavior:** local timezone calculations follow the timezone database; skipped or duplicated wall-clock times should be reviewed for business-critical schedules.

**Retry policy:** `retries=1` means **one retry after the first failed attempt**, i.e. two attempts maximum. A job can set `retries=0` for no retries, up to `retries=20`. Retries use small exponential backoff. Once exhausted, the cycle is permanently marked `failed`, not automatically re-run. Job attempts are timed out individually (`timeout_secs`, 1..3600). If the global `max-parallel` capacity is full, due cron jobs now wait asynchronously in a one-pending-entry-per-job queue instead of silently losing their slot. Once capacity opens, SQLite is checked again: a job deleted, disabled, or changed during the wait is not executed. Manual runs continue to return a conflict if no capacity is available. If a prior execution of the **same** job is still active, its overlapping scheduled slot is not queued (the no-overlap policy remains in place).

After an unexpected daemon crash, in-progress entries become `interrupted` and are intentionally **not automatically retried** to avoid accidental duplicate external side effects; an administrator can trigger a new manual run.

Task types:

- `shell`: executes a trusted script with `/bin/sh -c` (Windows: `cmd.exe /C`).
- `http`: request method, URL, optional string-valued headers and body. Only 2xx status counts as success.
- `exec`: an executable path and a JSON array of separate arguments, no shell interpolation.

Outputs and response bodies are shortened in history to avoid unbounded persisted logs. The task runs with the service account's OS permissions. **Never accept untrusted CMS editors**: running arbitrary shell commands gives the editor the service account's filesystem and network privileges.

## 6. Back up and restore between servers or remote DBs

On the source server:

```sh
mvnxcron backup --out "$HOME/mvnxcron-jobs.json"
```

On the destination server: configure its **new remote connection first** (`remote set --from-stdin`), start the destination daemon, then:

```sh
mvnxcron restore --file "$HOME/mvnxcron-jobs.json"
mvnxcron sync
mvnxcron status
```

The restore replaces all jobs in the selected destination remote with the backup job set. Its remote revision is generated from the destination's current revision; the backup's older revision is **not** replayed. Local execution history and secret files are excluded from backups; use separate secure DB backup tooling if you need history migration.

## 7. Build and publish GitHub Releases

[CI and release](.github/workflows/release.yml) runs only when a tag matching `v*` is pushed or updated. Formatting checks, Clippy and tests run first, then all eight targets are built and published. Branch pushes, pull requests and manual dispatches do not run the workflow.

To publish, commit the new version in `Cargo.toml` and `Cargo.lock`, then push a matching tag from that commit. For example, for version `0.1.5`:

```sh
git tag v0.1.5
git push origin v0.1.5
```

A `v*` tag push must match the package version. After checks and all eight builds pass, the workflow verifies the SHA-256 checksums and creates a GitHub Release with generated notes, archives and checksums. If the tag is moved and pushed again, the workflow reruns and replaces the existing release assets with the new archives and checksums. Only the publishing job requests `contents: write`, using the built-in `GITHUB_TOKEN`.

### Build manually

The release script runs `cargo test --all-targets` before packaging:

```sh
sh scripts/build.sh --all
# or, for your host platform only:
sh scripts/build.sh --target x86_64-unknown-linux-gnu
# or allow unsupported cross-targets to fail while packaging what can be built:
sh scripts/build.sh --all --skip-unavailable
```

The script builds the following eight target triples:

| OS | Architecture | libc/runtime | Rust target |
|---|---|---|---|
| Linux | x86_64 / amd64 | glibc | `x86_64-unknown-linux-gnu` |
| Linux | aarch64 / arm64 | glibc | `aarch64-unknown-linux-gnu` |
| Linux | x86_64 / amd64 | musl | `x86_64-unknown-linux-musl` |
| Linux | aarch64 / arm64 | musl | `aarch64-unknown-linux-musl` |
| Windows | x86_64 / amd64 | MSVC | `x86_64-pc-windows-msvc` |
| Windows | aarch64 / arm64 | MSVC | `aarch64-pc-windows-msvc` |
| macOS | x86_64 / amd64 | Darwin | `x86_64-apple-darwin` |
| macOS | aarch64 / arm64 | Darwin | `aarch64-apple-darwin` |

**Cross compilation is not automatic.** You must install each target using `rustup target add`, install a compatible C linker and native dependencies, and have platform-specific SDKs. `cargo-xwin` (if installed) is used for `*-windows-msvc` targets, `cargo-zigbuild` for other non-host targets (auto-detecting `SDKROOT` from `$HOME/.sdk/MacOSX*.sdk` when unset for Apple targets), `cross` next, otherwise Cargo uses your configured linker. Apple targets are most reliably built on macOS with a licensed Apple SDK (or a valid SDK pointed to by `SDKROOT`); Windows MSVC targets require `cargo-xwin` with cached Windows SDK/CRT or an MSVC toolchain. A script cannot legally supply an Apple SDK or make all targets work on a bare Linux machine. If a build fails, the script reports it and does **not** fabricate an archive.

Successful assets appear in `dist/`, for example:

```text
mvnxcron-v0.1.5-x86_64-unknown-linux-gnu.tar.gz
mvnxcron-v0.1.5-aarch64-unknown-linux-musl.tar.gz
mvnxcron-v0.1.5-x86_64-pc-windows-msvc.zip
mvnxcron-v0.1.5-aarch64-apple-darwin.tar.gz
```

Each archive contains a flat `mvnxcron` binary (Windows: `mvnxcron.exe`), README and LICENSE. Windows packaging requires `zip` or `7z`. The script also generates `.sha256` files when `sha256sum` or `shasum` is available.

### Install the published release through mise

After the Release exists and includes the matching asset:

```sh
mise use -g github:manhavn/mvnxcron
mise reshim
mvnxcron --version
mvnxcron --help
```

mise's GitHub backend recognizes release assets by OS, CPU architecture and Linux libc. It normally extracts the executable without custom backend configuration. If more than one binary for a given platform has an ambiguous name, set `asset_pattern` for that tool. See the [official mise GitHub backend documentation](https://mise.jdx.dev/dev-tools/backends/github.html).

## 8. Uninstall and hardening

Remove a user service while preserving configuration:

```sh
mvnxcron service remove
```

For system installations on systemd, Alpine, macOS and Windows, **purge also removes the local `mvnxcron` user only if the installer created it**. Keep the Unix scripts together with `xcron-system-account.sh` and use a matching build of the CLI. The installer records the account identity and data directory outside service-writable state (`/etc/mvnxcron-system-account` on Unix, `HKLM\SOFTWARE\mvnxcron` on Windows). Normal uninstall keeps that record for reinstall. Pre-existing, custom and replacement accounts are preserved. Older installations without a creation record cannot be identified safely and keep their accounts. User-mode purge never removes an OS account.

On Linux (systemd and Alpine), purge also removes the `mvnxcron` group if the installer created it, its recorded GID still matches and no other account uses it. Pre-existing groups, shared groups and groups without a creation record are kept. Preserving a group while removing its same-named account requires `usermod`. On Alpine, purge automatically runs `apk add --no-cache shadow` if `usermod` is missing. If installation fails, purge stops before removing the service or data. macOS and Windows installers do not create a dedicated group.

```sh
sudo ./scripts/xcron-gnu-uninstall-system.sh --purge     # systemd
sudo ./scripts/xcron-alpine-uninstall-system.sh --purge  # Alpine
sudo ./scripts/xcron-macos-uninstall-system.sh --purge   # macOS
```

```powershell
.\scripts\xcron-windows-uninstall-system.ps1 -Purge     # elevated
```

The root-run helpers (`xcron-gnu-*-root.sh`, `xcron-alpine-*-root.sh`, `xcron-macos-*-root.sh`, `xcron-windows-*-root.ps1`) create no OS account; their `--purge` / `-Purge` removes only the root/SYSTEM state directory after verifying ownership, permissions and the daemon lock.

Remove the startup registration **and purge the selected local state**:

```sh
mvnxcron --data-dir "$HOME/.local/state/mvnxcron" uninstall --yes --purge
# For a system unit:
sudo /home/ubuntu/.local/share/mise/shims/mvnxcron \
  --data-dir /home/ubuntu/.local/state/mvnxcron \
  uninstall --system --yes --purge
```

This removes the service and deletes **all files** in the selected `mvnxcron` directory, including SQLite history, credentials and any SQLite remote file stored there. System purge requires an explicit `--data-dir`. Purge rejects active daemons, broad root directories and paths that do not end in `mvnxcron`. Data and logs outside that directory and package-managed binaries are not removed. For an executable installed with mise:

```sh
mise uninstall -g github:manhavn/mvnxcron
# If necessary, remove the GitHub tool entry from your global mise config.
```

Delete any remote DB account, Firebase token, or previously issued external secrets independently. If the remote credentials are compromised, rotate them at the provider. Uninstall cannot guarantee forensic secure erase on SSDs, snapshots or backups.

Security notes:

1. Unix private files/directories are `0600`/`0700`; **same-user processes and root can still read them**. A binary cannot cryptographically enforce "only this CLI" against another process running with the same OS identity. Windows access depends on profile ACLs; check them for your environment. Consider systemd encrypted credentials or a hardware-backed key store if you require stronger at-rest guarantees.
2. Leave CMS bound to localhost and use SSH port forwarding; the admin token is a bearer credential. Local control uses a separate random secret and is only served to loopback peers. Both tokens can be stolen by a fully compromised service account.
3. Use least-privilege database credentials, TLS for remote traffic, dedicated non-root OS accounts, restricted filesystem access, firewall policy and patch management. Do not expose HTTP tasks that can reach sensitive internal endpoints to untrusted editors.
4. Job scripts and child processes can create output files, spawn grandchildren or leak credentials of their own. This program controls its own state directory, not every side effect generated by a custom job.
5. Local run history is not replicated. A remote DB outage does **not** stop scheduled jobs already cached locally, but a new CMS configuration change cannot be committed while remote is unreachable.

## Project layout

```text
src/main.rs       CLI / local control
src/service.rs    startup options, service commands and file logs
src/service/      systemd, OpenRC, launchd and Windows Task Scheduler
src/daemon.rs     daemon lifecycle, singleton lock, sync loop, token state
src/api.rs        authenticated CMS and localhost control APIs
src/remote.rs     SQL / libSQL / Mongo / Firebase adapters
src/store.rs      SQLite execution cache, revision metadata, history, secrets
src/scheduler.rs  cron matching, missed-run recovery, retries, task execution
src/model.rs      data model and validation
web/              embedded CMS HTML / CSS / JavaScript
examples/         remote connection templates, env.example + sample portable backup
scripts/          build / format / test / release packaging
```

## Known limitations

- **Source not build-verified in the generator's environment.** A real `cargo check`, `cargo test`, and target compilation are mandatory before production usage. Native dependencies and API versions may require adjustments on your OS.
- This is a **single-daemon** scheduler, not a distributed scheduler; if several servers point to the same remote they each execute jobs in their own local SQLite state. Use separate job namespaces/remote instances or add distributed leases before scaling multiple replicas.
- Five-field minute-level cron only, **latest due cycle** catch-up only, no unlimited replay, and no guarantee of exactly-once external side effects after process or OS crashes.
- Remote config is a **single versioned document/row**. The architecture is efficient for up to 5000 jobs but isn't designed for thousands of independently edited jobs per second.
- `libsql` remote is supported through its HTTP protocol; a local SQLite file is a separate adapter and not a libSQL embedded replica.
- Windows startup uses Task Scheduler, not the Windows Service Control Manager. Firebase bearer renewal, automatic certificate management, encrypted-at-rest secret vaults and resource-isolated child execution are **not** implemented.
- Automatic cleanup can delete only state owned by mvnxcron itself, not external credentials, remote data, downloaded backups, or arbitrary files produced by user scripts.

---

Licensed under MIT. Contributions, provider integration tests, and production-hardening PRs are welcome.
