mod api;
mod daemon;
mod model;
mod remote;
mod scheduler;
mod service;
mod store;

use anyhow::{bail, Context as _, Result};
use clap::{Parser, Subcommand};
use model::{RemoteConfig, RemoteProvider};
use service::{LogArgs, LogFormat, LogLevel, RunArgs, ServiceAction};
use std::{io::Read, path::PathBuf};
use store::{write_private, Paths};
use tracing_subscriber::EnvFilter;

const ROOT_SHORT_HELP: &str = "\
Quick examples:
  mvnxcron remote set --from-stdin < examples/remote-sqlite.json
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" run
  mvnxcron --no-log status
  mvnxcron --help   # show full CLI & database examples";

const ROOT_LONG_HELP: &str = "\
Full Examples:
  1) Configure remote database (choose ONE method):
     # Recommended (reads JSON from stdin; avoids secrets in process args):
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --from-stdin < examples/remote-postgres.json
     # From a private JSON file (0600):
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --file \"$HOME/.config/mvnxcron-remote.json\"
     # Direct CLI flags (dev/testing or via MVNXCRON_REMOTE_* env vars):
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --provider sqlite --url \"sqlite:///tmp/mvnxcron-remote.sqlite3\"

  2) Run daemon with full runtime, database, and log options:
     mvnxcron \\
       --data-dir \"$HOME/.local/state/mvnxcron\" \\
       --local-db \"$HOME/.local/state/mvnxcron/cache.sqlite3\" \\
       --log-level info --log-format compact \\
       --log-file \"$HOME/.local/state/mvnxcron/daemon.log\" \\
       run \\
       --bind 127.0.0.1 --port 57321 \\
       --remote-check-secs 300 --initial-sync-delay-secs 30 --max-parallel 4

  3) Disable CLI / daemon logs:
     mvnxcron --no-log status
     mvnxcron --log-level off run
     mvnxcron --quiet sync

  4) Manage startup (systemd, OpenRC, macOS launchd or Windows Task Scheduler):
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" --log-level info service install --bind 127.0.0.1 --port 57321
     mvnxcron service status
     mvnxcron service logs -n 100 --follow
     mvnxcron service restart

  5) Control a running daemon:
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" admin token
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" sync
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" sync --if-changed
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" backup --out \"$HOME/mvnxcron-jobs.json\"
     mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" restore --file \"$HOME/mvnxcron-jobs.json\"

Environment variables:
  MVNXCRON_DATA_DIR, MVNXCRON_LOCAL_DB, MVNXCRON_BIND, MVNXCRON_PORT,
  MVNXCRON_REMOTE_CHECK_SECS, MVNXCRON_INITIAL_SYNC_DELAY_SECS, MVNXCRON_MAX_PARALLEL,
  MVNXCRON_NO_REMOTE_SYNC, MVNXCRON_REMOTE_FILE, MVNXCRON_REMOTE_PROVIDER,
  MVNXCRON_REMOTE_URL, MVNXCRON_REMOTE_TOKEN, MVNXCRON_REMOTE_DATABASE,
  MVNXCRON_REMOTE_NAMESPACE, MVNXCRON_LOG_LEVEL, MVNXCRON_NO_LOG, MVNXCRON_QUIET,
  MVNXCRON_LOG_FORMAT, MVNXCRON_LOG_FILE, MVNXCRON_NO_COLOR,
  MVNXCRON_CONTROL_PORT, MVNXCRON_CONTROL_TIMEOUT_SECS, RUST_LOG
  (See examples/env.example for a full template.)";

const RUN_EXAMPLES: &str = "\
Examples:
  # Full foreground run with explicit paths, log file, and tuning
  mvnxcron \\
    --data-dir \"$HOME/.local/state/mvnxcron\" \\
    --local-db \"$HOME/.local/state/mvnxcron/cache.sqlite3\" \\
    --log-level debug --log-format compact \\
    --log-file \"$HOME/.local/state/mvnxcron/daemon.log\" \\
    run --bind 127.0.0.1 --port 57321 \\
        --remote-check-secs 300 --initial-sync-delay-secs 30 --max-parallel 4

  # Run offline / cache-only without background remote polling, and disable logs
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" --no-log run --no-remote-sync

  # Save remote config from a JSON file and start immediately
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" run --remote-file examples/remote-sqlite.json";

const REMOTE_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --from-stdin < examples/remote-postgres.json
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --file \"$HOME/.config/mvnxcron-remote.json\"
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --provider sqlite --url \"sqlite:///tmp/remote.sqlite3\"
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote show
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote clear";

const REMOTE_SET_EXAMPLES: &str = "\
Examples:
  # Recommended: read JSON over stdin
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --from-stdin < examples/remote-postgres.json
  # Read JSON from a private file
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" remote set --file \"$HOME/.config/mvnxcron-remote.json\"
  # Direct flags (SQLite / Postgres / Mongo / Firebase / libSQL)
  mvnxcron remote set --provider sqlite --url \"sqlite:///home/user/.local/state/mvnxcron/remote.sqlite3\"
  mvnxcron remote set --provider mongo --url \"mongodb+srv://user:pass@cluster.example.net/\" --database mvnxcron
  mvnxcron remote set --provider firebase --url \"https://proj-default-rtdb.firebaseio.com\" --token \"TOKEN\" --namespace mvnxcron";

const SERVICE_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" service install --bind 127.0.0.1 --port 57321
  mvnxcron service status
  mvnxcron service logs -n 100 --follow
  mvnxcron service restart
  mvnxcron service stop
  mvnxcron service start
  mvnxcron service remove";

const SYNC_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" sync
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" sync --if-changed
  mvnxcron --no-log --control-port 57321 --control-timeout-secs 15 sync";

const STATUS_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" status
  mvnxcron --no-log --control-port 57321 status";

const ADMIN_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" admin token
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" --no-log admin token
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" admin logout";

const BACKUP_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" backup --out \"$HOME/mvnxcron-jobs.json\"
  mvnxcron --quiet backup --out /tmp/jobs.json";

const RESTORE_EXAMPLES: &str = "\
Examples:
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" restore --file examples/sample-backup.json
  mvnxcron --no-log restore --file \"$HOME/mvnxcron-jobs.json\"";

const UNINSTALL_EXAMPLES: &str = "\
Examples:
  mvnxcron uninstall --yes
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" uninstall --yes --purge
  sudo /home/ubuntu/.local/share/mise/shims/mvnxcron --data-dir /home/ubuntu/.local/state/mvnxcron uninstall --system --yes --purge";

#[derive(Parser, Debug)]
#[command(
    name = "mvnxcron",
    version,
    about = "Local-first cron daemon, remote CMS configuration, and SQLite run history",
    long_about = None,
    after_help = ROOT_SHORT_HELP,
    after_long_help = ROOT_LONG_HELP
)]
struct Cli {
    #[arg(
        long,
        global = true,
        value_name = "DIR",
        env = "MVNXCRON_DATA_DIR",
        help = "Private state directory (never place this on a shared filesystem)."
    )]
    data_dir: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        value_name = "FILE",
        env = "MVNXCRON_LOCAL_DB",
        help = "Override path for the local SQLite cache & history file (default: <data-dir>/cache.sqlite3)."
    )]
    local_db: Option<PathBuf>,
    #[command(flatten)]
    log: LogArgs,
    #[arg(
        long,
        global = true,
        value_name = "PORT",
        env = "MVNXCRON_CONTROL_PORT",
        help = "Override loopback daemon port for CLI control commands (default: read from <data-dir>/port)."
    )]
    control_port: Option<u16>,
    #[arg(
        long,
        global = true,
        value_name = "SECS",
        default_value_t = 30,
        env = "MVNXCRON_CONTROL_TIMEOUT_SECS",
        help = "Timeout in seconds for CLI control API requests."
    )]
    control_timeout_secs: u64,
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the scheduler in the foreground (use service install for automatic startup).
    #[command(after_long_help = RUN_EXAMPLES)]
    Run(RunArgs),
    /// Manage login or boot startup with systemd, OpenRC, launchd or Windows Task Scheduler.
    #[command(after_long_help = SERVICE_EXAMPLES)]
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Securely configure the remote database; credentials never go into service arguments.
    #[command(after_long_help = REMOTE_EXAMPLES)]
    Remote {
        #[command(subcommand)]
        action: RemoteAction,
    },
    /// Rotate or revoke the exclusive, in-memory CMS administrator token.
    #[command(after_long_help = ADMIN_EXAMPLES)]
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// Query the running daemon over the loopback control API.
    #[command(after_long_help = STATUS_EXAMPLES)]
    Status,
    /// Pull remote configuration into the local SQLite cache now.
    #[command(after_long_help = SYNC_EXAMPLES)]
    Sync {
        #[arg(
            long,
            help = "Only pull from remote when the remote revision or identity changed."
        )]
        if_changed: bool,
    },
    /// Export job configuration (no DB credentials and no execution history) as portable JSON.
    #[command(after_long_help = BACKUP_EXAMPLES)]
    Backup {
        #[arg(long, value_name = "FILE", help = "Destination JSON file path.")]
        out: PathBuf,
    },
    /// Restore job configuration to the selected remote and local mirror.
    #[command(after_long_help = RESTORE_EXAMPLES)]
    Restore {
        #[arg(long, value_name = "FILE", help = "Source portable backup JSON file.")]
        file: PathBuf,
    },
    /// Disable the service and optionally purge state. Does not remove mise-managed binaries.
    #[command(after_long_help = UNINSTALL_EXAMPLES)]
    Uninstall {
        #[arg(long, help = "Remove the system unit (rather than the user unit).")]
        system: bool,
        #[arg(
            long,
            help = "Delete local state and credentials. With --system, also remove the installer-created account and its verified private group."
        )]
        purge: bool,
        #[arg(
            long,
            help = "Confirm destructive uninstall without an interactive prompt."
        )]
        yes: bool,
    },
}

#[derive(Subcommand, Debug)]
enum RemoteAction {
    /// Save RemoteConfig from stdin, a JSON file, or CLI flags/env vars in a private 0600 file.
    #[command(after_long_help = REMOTE_SET_EXAMPLES)]
    Set {
        #[arg(
            long,
            help = "Read complete remote configuration as JSON from stdin (recommended)."
        )]
        from_stdin: bool,
        #[arg(
            long,
            value_name = "FILE",
            help = "Read complete remote configuration from a JSON file."
        )]
        file: Option<PathBuf>,
        #[arg(
            long,
            value_enum,
            value_name = "PROVIDER",
            env = "MVNXCRON_REMOTE_PROVIDER",
            help = "Remote database provider when configuring via flags/env vars."
        )]
        provider: Option<RemoteProvider>,
        #[arg(
            long,
            value_name = "URL",
            env = "MVNXCRON_REMOTE_URL",
            help = "Remote DB URL, SQLite path, libSQL URL, or Firebase RTDB URL."
        )]
        url: Option<String>,
        #[arg(
            long,
            value_name = "TOKEN",
            default_value = "",
            env = "MVNXCRON_REMOTE_TOKEN",
            help = "Auth token for libSQL or Firebase."
        )]
        token: String,
        #[arg(
            long,
            value_name = "NAME",
            default_value = "",
            env = "MVNXCRON_REMOTE_DATABASE",
            help = "Logical database name (required for MongoDB)."
        )]
        database: String,
        #[arg(
            long,
            value_name = "PATH",
            default_value = "mvnxcron",
            env = "MVNXCRON_REMOTE_NAMESPACE",
            help = "Namespace / Firebase RTDB root path."
        )]
        namespace: String,
    },
    /// Display provider and masked configuration metadata, never secrets.
    Show,
    /// Remove saved credentials (will prevent later remote sync).
    Clear,
}

#[derive(Subcommand, Debug)]
enum AdminAction {
    /// Print a NEW CMS login token, invalidating the old token immediately.
    Token,
    /// Invalidate the active token immediately.
    Logout,
}

fn init_fmt<W>(filter: EnvFilter, ansi: bool, format: LogFormat, writer: W)
where
    W: for<'writer> tracing_subscriber::fmt::MakeWriter<'writer> + Send + Sync + 'static,
{
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(ansi)
        .with_writer(writer);
    match format {
        LogFormat::Compact => builder.compact().init(),
        LogFormat::Full => builder.init(),
        LogFormat::Pretty => builder.pretty().init(),
    }
}

fn init_logging(log: &LogArgs) -> Result<()> {
    if log.no_log || log.quiet || log.log_level == Some(LogLevel::Off) {
        return Ok(());
    }
    let filter = match log.log_level {
        Some(level) => EnvFilter::new(format!("mvnxcron={}", level.as_str())),
        None => {
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("mvnxcron=info"))
        }
    };
    if let Some(ref path) = log.log_file {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(path)?
        };
        #[cfg(not(unix))]
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        init_fmt(filter, false, log.log_format, std::sync::Mutex::new(file));
    } else {
        init_fmt(filter, !log.no_color, log.log_format, std::io::stderr);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    // For service commands --log-file belongs to the daemon, not the installer.
    // In particular, never open a service account's log as root.
    if !matches!(
        cli.command,
        Commands::Service { .. } | Commands::Uninstall { .. }
    ) {
        init_logging(&cli.log)?;
    }
    let explicit = cli.data_dir.is_some();
    let paths = Paths::new(cli.data_dir)?.with_local_db(cli.local_db);
    let quiet = cli.log.quiet;
    let control_port = cli.control_port;
    let control_timeout = cli.control_timeout_secs;
    match cli.command {
        Commands::Run(a) => {
            if let Some(cfg) = a.remote.resolve()? {
                paths.save_secret(&cfg)?;
            }
            daemon::run(
                paths,
                a.bind,
                a.port,
                a.remote_check_secs,
                a.initial_sync_delay_secs,
                a.max_parallel,
                a.no_remote_sync,
            )
            .await
        }
        Commands::Service { action } => service::act(action, &paths, explicit, &cli.log, quiet),
        Commands::Remote { action } => remote_action(&paths, action, quiet),
        Commands::Admin { action } => match action {
            AdminAction::Token => {
                let data = control_call(
                    &paths,
                    reqwest::Method::POST,
                    "token",
                    None,
                    control_port,
                    control_timeout,
                )
                .await?;
                let token = data
                    .get("token")
                    .and_then(|v| v.as_str())
                    .context("Missing token")?;
                println!("{token}");
                Ok(())
            }
            AdminAction::Logout => {
                control_call(
                    &paths,
                    reqwest::Method::POST,
                    "logout",
                    None,
                    control_port,
                    control_timeout,
                )
                .await?;
                if !quiet {
                    println!("CMS session revoked.");
                }
                Ok(())
            }
        },
        Commands::Status => {
            let data = control_call(
                &paths,
                reqwest::Method::GET,
                "status",
                None,
                control_port,
                control_timeout,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Sync { if_changed } => {
            let op = if if_changed {
                "sync?force=false"
            } else {
                "sync"
            };
            let data = control_call(
                &paths,
                reqwest::Method::POST,
                op,
                None,
                control_port,
                control_timeout,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Backup { out } => {
            let data = control_call(
                &paths,
                reqwest::Method::GET,
                "backup",
                None,
                control_port,
                control_timeout,
            )
            .await?;
            write_private(&out, &serde_json::to_vec_pretty(&data)?)?;
            if !quiet {
                println!("Configuration backup written: {}", out.display());
            }
            Ok(())
        }
        Commands::Restore { file } => {
            let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
            let data = control_call(
                &paths,
                reqwest::Method::POST,
                "restore",
                Some(data),
                control_port,
                control_timeout,
            )
            .await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Uninstall { system, purge, yes } => {
            if !yes {
                bail!("Uninstall requires --yes. Use --purge to delete credentials, SQLite history, and all local data.");
            }
            if system && purge && !explicit {
                bail!("--system --purge requires an explicit --data-dir");
            }
            let purge_root = purge
                .then(|| service::confirm_safe_root(&paths.root))
                .transpose()?;
            #[cfg(target_os = "linux")]
            if let Some(root) = purge_root.as_deref().filter(|_| system) {
                service::unix_account_cleanup(root, "check")?;
            }
            service::remove_unit(system, quiet)?;
            if let Some(root) = purge_root {
                if paths.root.try_exists()? {
                    let lock_path = paths.root.join("daemon.lock");
                    let lock = if lock_path.try_exists()? {
                        let file = std::fs::File::open(lock_path)?;
                        fs2::FileExt::try_lock_exclusive(&file)
                            .context("Refusing to purge an active daemon's state")?;
                        Some(file)
                    } else {
                        None
                    };
                    std::fs::remove_dir_all(&paths.root)?;
                    drop(lock);
                }
                if system {
                    service::purge_account(&root)?;
                }
                if !quiet {
                    println!("Purged data directory: {}", paths.root.display());
                }
            }
            if !quiet {
                println!("To remove the executable installed by mise: mise uninstall -g github:manhavn/mvnxcron");
            }
            Ok(())
        }
    }
}

fn remote_action(paths: &Paths, action: RemoteAction, quiet: bool) -> Result<()> {
    match action {
        RemoteAction::Set {
            from_stdin,
            file,
            provider,
            url,
            token,
            database,
            namespace,
        } => {
            if from_stdin && file.is_some() {
                bail!("Use either --from-stdin or --file, not both");
            }
            let cfg: RemoteConfig = if from_stdin {
                let mut json = String::new();
                std::io::stdin().read_to_string(&mut json)?;
                serde_json::from_str(&json).context("Invalid remote configuration JSON")?
            } else if let Some(path) = file {
                let bytes = std::fs::read(&path)
                    .with_context(|| format!("Reading remote config file: {}", path.display()))?;
                serde_json::from_slice(&bytes)
                    .with_context(|| format!("Invalid remote config JSON in {}", path.display()))?
            } else if let Some(provider) = provider {
                let url = url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .context("--provider requires --url")?
                    .to_owned();
                RemoteConfig {
                    provider,
                    url,
                    token,
                    database,
                    namespace,
                }
            } else if url.is_some() {
                bail!("--url requires --provider");
            } else {
                bail!("Provide --from-stdin, --file <FILE>, or --provider <PROVIDER> --url <URL>");
            };
            cfg.validate()?;
            paths.save_secret(&cfg)?;
            if !quiet {
                println!("Remote configuration stored privately. Restart is not necessary; use 'mvnxcron sync' to refresh now.");
            }
        }
        RemoteAction::Show => {
            if let Some(cfg) = paths.remote_config()? {
                // Never display the URL: SQL and Mongo URLs may embed usernames and passwords.
                println!(
                    "Provider: {:?}\nDatabase: {}\nNamespace: {}\nURL: [redacted]\nAuthentication: [redacted]",
                    cfg.provider,
                    if cfg.database.is_empty() {
                        "(default)"
                    } else {
                        &cfg.database
                    },
                    cfg.namespace
                );
            } else {
                println!("Remote database not configured.");
            }
        }
        RemoteAction::Clear => {
            if paths.secret_file().is_file() {
                std::fs::remove_file(paths.secret_file())?;
            }
            if !quiet {
                println!("Remote credentials removed. Cached jobs remain available offline.");
            }
        }
    }
    Ok(())
}

async fn control_call(
    paths: &Paths,
    method: reqwest::Method,
    operation: &str,
    body: Option<serde_json::Value>,
    control_port: Option<u16>,
    timeout_secs: u64,
) -> Result<serde_json::Value> {
    let port = match control_port {
        Some(p) => p,
        None => paths.current_port()?,
    };
    let secret = paths.control_secret()?;
    let url = format!("http://127.0.0.1:{port}/api/control/{operation}");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(timeout_secs.max(1)))
        .build()?;
    let mut request = client.request(method, url).header("x-mvnx-control", secret);
    if let Some(json) = body {
        request = request.json(&json);
    }
    let response = request
        .send()
        .await
        .context("Cannot reach local daemon; check 'mvnxcron service status'")?;
    let status = response.status();
    let text = response.text().await?;
    if !status.is_success() {
        bail!("Daemon replied {status}: {text}");
    }
    Ok(serde_json::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_debug_assert() {
        Cli::command().debug_assert();
    }

    #[test]
    fn cli_parses_global_logging_db_and_control_flags() {
        let cli = Cli::try_parse_from([
            "mvnxcron",
            "--data-dir",
            "/tmp/data",
            "--local-db",
            "/tmp/custom.sqlite3",
            "--no-log",
            "--control-port",
            "57400",
            "--control-timeout-secs",
            "10",
            "sync",
            "--if-changed",
        ])
        .unwrap();
        assert_eq!(cli.data_dir, Some(PathBuf::from("/tmp/data")));
        assert_eq!(cli.local_db, Some(PathBuf::from("/tmp/custom.sqlite3")));
        assert!(cli.log.no_log);
        assert_eq!(cli.control_port, Some(57400));
        assert_eq!(cli.control_timeout_secs, 10);
        assert!(matches!(cli.command, Commands::Sync { if_changed: true }));
    }

    #[test]
    fn cli_parses_run_with_remote_and_log_args_without_leaking_secrets() {
        let cli = Cli::try_parse_from([
            "mvnxcron",
            "--log-level",
            "debug",
            "--log-format",
            "pretty",
            "--log-file",
            "/tmp/mvnx.log",
            "--no-color",
            "run",
            "--bind",
            "127.0.0.1",
            "--port",
            "57322",
            "--no-remote-sync",
            "--remote-provider",
            "sqlite",
            "--remote-url",
            "sqlite:///tmp/secret-remote.sqlite3",
            "--remote-token",
            "super-secret",
        ])
        .unwrap();
        assert_eq!(cli.log.log_level, Some(LogLevel::Debug));
        assert_eq!(cli.log.log_format, LogFormat::Pretty);
        assert_eq!(cli.log.log_file, Some(PathBuf::from("/tmp/mvnx.log")));
        assert!(cli.log.no_color);
        assert_eq!(
            cli.log.as_args(),
            vec![
                "--log-level",
                "debug",
                "--log-format",
                "pretty",
                "--log-file",
                "/tmp/mvnx.log",
                "--no-color"
            ]
        );
        if let Commands::Run(run) = cli.command {
            assert!(run.no_remote_sync);
            let serialized = run.as_args().join(" ");
            assert!(serialized.contains("--no-remote-sync"));
            assert!(!serialized.contains("super-secret"));
            assert!(!serialized.contains("secret-remote.sqlite3"));
            let cfg = run.remote.resolve().unwrap().unwrap();
            assert_eq!(cfg.provider, RemoteProvider::Sqlite);
            assert_eq!(cfg.url, "sqlite:///tmp/secret-remote.sqlite3");
        } else {
            panic!("expected Run command");
        }
    }

    #[test]
    fn cli_parses_service_logs_and_remote_set() {
        let logs_cli = Cli::try_parse_from([
            "mvnxcron", "-q", "service", "logs", "--system", "-f", "-n", "250",
        ])
        .unwrap();
        assert!(logs_cli.log.quiet);
        assert_eq!(logs_cli.log.as_args(), vec!["--quiet"]);
        match logs_cli.command {
            Commands::Service {
                action:
                    ServiceAction::Logs {
                        system,
                        follow,
                        lines,
                    },
            } => {
                assert!(system);
                assert!(follow);
                assert_eq!(lines, 250);
            }
            _ => panic!("expected Service Logs"),
        }

        let remote_cli = Cli::try_parse_from([
            "mvnxcron",
            "remote",
            "set",
            "--provider",
            "mongo",
            "--url",
            "mongodb+srv://user:pass@cluster.example.net/",
            "--database",
            "mvnxcron",
        ])
        .unwrap();
        assert!(matches!(
            remote_cli.command,
            Commands::Remote {
                action: RemoteAction::Set { .. }
            }
        ));
    }
}
