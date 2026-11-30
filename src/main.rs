mod api;
mod daemon;
mod model;
mod remote;
mod scheduler;
mod service;
mod store;

use anyhow::{bail, Context as _, Result};
use clap::{Parser, Subcommand};
use model::RemoteConfig;
use service::{RunArgs, ServiceAction};
use std::{io::Read, path::PathBuf};
use store::{write_private, Paths};

#[derive(Parser, Debug)]
#[command(name="mvnxcron", version, about="Local-first cron daemon, remote CMS configuration, and SQLite run history", long_about=None)]
struct Cli {
    #[arg(
        long,
        global = true,
        env = "MVNXCRON_DATA_DIR",
        help = "Private state directory (never place this on a shared filesystem)."
    )]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Commands,
}
#[derive(Subcommand, Debug)]
enum Commands {
    /// Start the scheduler daemon in the foreground (use systemd for background boot).
    Run(RunArgs),
    /// Install, manage, and remove Linux systemd units.
    Service {
        #[command(subcommand)]
        action: ServiceAction,
    },
    /// Securely configure the remote database; credentials never go into service arguments.
    Remote {
        #[command(subcommand)]
        action: RemoteAction,
    },
    /// Rotate or revoke the exclusive, in-memory CMS administrator token.
    Admin {
        #[command(subcommand)]
        action: AdminAction,
    },
    /// Query the running daemon over the loopback control API.
    Status,
    /// Force a remote-to-local sync now, even if the revision did not change.
    Sync,
    /// Export job configuration (no DB credentials and no execution history) as portable JSON.
    Backup {
        #[arg(long, value_name = "FILE")]
        out: PathBuf,
    },
    /// Restore job configuration to the selected remote and local mirror.
    Restore {
        #[arg(long, value_name = "FILE")]
        file: PathBuf,
    },
    /// Disable the service and optionally purge state. Does not remove mise-managed binaries.
    Uninstall {
        #[arg(long, help = "Remove the system unit (rather than the user unit).")]
        system: bool,
        #[arg(
            long,
            help = "Delete local SQLite history and ALL stored DB credentials."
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
    /// Read a RemoteConfig JSON document from stdin and save in a private 0600 file.
    Set {
        #[arg(
            long,
            required = true,
            help = "Read complete remote configuration as JSON from stdin."
        )]
        from_stdin: bool,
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

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "mvnxcron=info".into()),
        )
        .init();
    let cli = Cli::parse();
    let explicit = cli.data_dir.is_some();
    let paths = Paths::new(cli.data_dir)?;
    match cli.command {
        Commands::Run(a) => {
            daemon::run(
                paths,
                a.bind,
                a.port,
                a.remote_check_secs,
                a.initial_sync_delay_secs,
                a.max_parallel,
            )
            .await
        }
        Commands::Service { action } => service::act(action, &paths, explicit),
        Commands::Remote { action } => remote_action(&paths, action),
        Commands::Admin { action } => match action {
            AdminAction::Token => {
                let data = control_call(&paths, reqwest::Method::POST, "token", None).await?;
                let token = data
                    .get("token")
                    .and_then(|v| v.as_str())
                    .context("Missing token")?;
                println!("{token}");
                Ok(())
            }
            AdminAction::Logout => {
                control_call(&paths, reqwest::Method::POST, "logout", None).await?;
                println!("CMS session revoked.");
                Ok(())
            }
        },
        Commands::Status => {
            let data = control_call(&paths, reqwest::Method::GET, "status", None).await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Sync => {
            let data = control_call(&paths, reqwest::Method::POST, "sync", None).await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Backup { out } => {
            let data = control_call(&paths, reqwest::Method::GET, "backup", None).await?;
            write_private(&out, &serde_json::to_vec_pretty(&data)?)?;
            println!("Configuration backup written: {}", out.display());
            Ok(())
        }
        Commands::Restore { file } => {
            let data: serde_json::Value = serde_json::from_slice(&std::fs::read(&file)?)?;
            let data = control_call(&paths, reqwest::Method::POST, "restore", Some(data)).await?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            Ok(())
        }
        Commands::Uninstall { system, purge, yes } => {
            if !yes {
                bail!("Uninstall requires --yes. Use --purge to delete credentials, SQLite history, and all local data.");
            }
            service::remove_unit(system)?;
            if purge {
                service::confirm_safe_root(&paths.root)?;
                if paths.root.exists() {
                    std::fs::remove_dir_all(&paths.root)?;
                }
                println!("Purged data directory: {}", paths.root.display());
            }
            println!("To remove the executable installed by mise: mise uninstall -g github:manhavn/mvnxcron");
            Ok(())
        }
    }
}

fn remote_action(paths: &Paths, action: RemoteAction) -> Result<()> {
    match action {
        RemoteAction::Set { from_stdin } => {
            if !from_stdin {
                bail!("Use --from-stdin to supply JSON securely");
            }
            let mut json = String::new();
            std::io::stdin().read_to_string(&mut json)?;
            let cfg: RemoteConfig =
                serde_json::from_str(&json).context("Invalid remote configuration JSON")?;
            cfg.validate()?;
            paths.save_secret(&cfg)?;
            println!("Remote configuration stored privately. Restart is not necessary; use 'mvnxcron sync' to refresh now.");
        }
        RemoteAction::Show => {
            if let Some(cfg) = paths.remote_config()? {
                // Never display the URL: SQL and Mongo URLs may embed usernames and passwords.
                println!("Provider: {:?}\nDatabase: {}\nNamespace: {}\nURL: [redacted]\nAuthentication: [redacted]", cfg.provider,
                    if cfg.database.is_empty() { "(default)" } else { &cfg.database }, cfg.namespace);
            } else {
                println!("Remote database not configured.");
            }
        }
        RemoteAction::Clear => {
            if paths.secret_file().is_file() {
                std::fs::remove_file(paths.secret_file())?;
            }
            println!("Remote credentials removed. Cached jobs remain available offline.");
        }
    }
    Ok(())
}

async fn control_call(
    paths: &Paths,
    method: reqwest::Method,
    operation: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value> {
    let port = paths.current_port()?;
    let secret = paths.control_secret()?;
    let url = format!("http://127.0.0.1:{port}/api/control/{operation}");
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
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
