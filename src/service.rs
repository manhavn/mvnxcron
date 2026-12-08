use crate::{
    model::{RemoteConfig, RemoteProvider},
    store::Paths,
};
use anyhow::{bail, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogLevel {
    Off,
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}
impl LogLevel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Error => "error",
            Self::Warn => "warn",
            Self::Info => "info",
            Self::Debug => "debug",
            Self::Trace => "trace",
        }
    }
}

#[derive(clap::ValueEnum, Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogFormat {
    Compact,
    Full,
    Pretty,
}
impl LogFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Compact => "compact",
            Self::Full => "full",
            Self::Pretty => "pretty",
        }
    }
}

#[derive(clap::Args, Debug, Clone)]
pub struct LogArgs {
    #[arg(
        long,
        global = true,
        value_enum,
        value_name = "LEVEL",
        env = "MVNXCRON_LOG_LEVEL",
        help = "Log verbosity level (overrides RUST_LOG). Use 'off' to disable logs."
    )]
    pub log_level: Option<LogLevel>,
    #[arg(
        long,
        global = true,
        env = "MVNXCRON_NO_LOG",
        help = "Disable all CLI and daemon tracing logs."
    )]
    pub no_log: bool,
    #[arg(
        short,
        long,
        global = true,
        env = "MVNXCRON_QUIET",
        help = "Disable all logs and suppress non-essential CLI status messages."
    )]
    pub quiet: bool,
    #[arg(
        long,
        global = true,
        value_enum,
        default_value_t = LogFormat::Compact,
        value_name = "FORMAT",
        env = "MVNXCRON_LOG_FORMAT",
        help = "Log output format."
    )]
    pub log_format: LogFormat,
    #[arg(
        long,
        global = true,
        value_name = "FILE",
        env = "MVNXCRON_LOG_FILE",
        help = "Append logs to FILE instead of stderr (created with 0600 on Unix)."
    )]
    pub log_file: Option<PathBuf>,
    #[arg(
        long,
        global = true,
        env = "MVNXCRON_NO_COLOR",
        help = "Disable ANSI colors in log output."
    )]
    pub no_color: bool,
}
impl LogArgs {
    pub fn as_args(&self) -> Vec<String> {
        if self.no_log {
            return vec!["--no-log".into()];
        }
        if self.quiet {
            return vec!["--quiet".into()];
        }
        let mut args = Vec::new();
        if let Some(level) = self.log_level {
            args.push("--log-level".into());
            args.push(level.as_str().into());
        }
        if self.log_format != LogFormat::Compact {
            args.push("--log-format".into());
            args.push(self.log_format.as_str().into());
        }
        if let Some(ref file) = self.log_file {
            args.push("--log-file".into());
            args.push(file.to_string_lossy().into_owned());
        }
        if self.no_color {
            args.push("--no-color".into());
        }
        args
    }
}

#[derive(clap::Args, Debug, Clone, Default)]
pub struct RemoteOverrideArgs {
    #[arg(
        long,
        value_name = "FILE",
        env = "MVNXCRON_REMOTE_FILE",
        help = "Load and save remote DB config from a JSON file before starting."
    )]
    pub remote_file: Option<PathBuf>,
    #[arg(
        long,
        value_enum,
        value_name = "PROVIDER",
        env = "MVNXCRON_REMOTE_PROVIDER",
        help = "Remote database provider to save before starting (requires --remote-url)."
    )]
    pub remote_provider: Option<RemoteProvider>,
    #[arg(
        long,
        value_name = "URL",
        env = "MVNXCRON_REMOTE_URL",
        help = "Remote database URL/path (prefer 'remote set --from-stdin' or env vars in production)."
    )]
    pub remote_url: Option<String>,
    #[arg(
        long,
        value_name = "TOKEN",
        default_value = "",
        env = "MVNXCRON_REMOTE_TOKEN",
        help = "Auth token for libSQL/Firebase when using --remote-provider."
    )]
    pub remote_token: String,
    #[arg(
        long,
        value_name = "NAME",
        default_value = "",
        env = "MVNXCRON_REMOTE_DATABASE",
        help = "Logical database name (required for MongoDB)."
    )]
    pub remote_database: String,
    #[arg(
        long,
        value_name = "PATH",
        default_value = "mvnxcron",
        env = "MVNXCRON_REMOTE_NAMESPACE",
        help = "Namespace / Firebase RTDB root path."
    )]
    pub remote_namespace: String,
}
impl RemoteOverrideArgs {
    pub fn is_specified(&self) -> bool {
        self.remote_file.is_some() || self.remote_provider.is_some() || self.remote_url.is_some()
    }
    pub fn resolve(&self) -> Result<Option<RemoteConfig>> {
        if let Some(ref path) = self.remote_file {
            let bytes = fs::read(path)
                .with_context(|| format!("Reading remote config file: {}", path.display()))?;
            let cfg: RemoteConfig = serde_json::from_slice(&bytes)
                .with_context(|| format!("Invalid remote config JSON in {}", path.display()))?;
            cfg.validate()?;
            return Ok(Some(cfg));
        }
        if let Some(provider) = self.remote_provider {
            let url = self
                .remote_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .context("--remote-provider requires --remote-url")?
                .to_owned();
            let namespace = if self.remote_namespace.is_empty() {
                "mvnxcron".to_owned()
            } else {
                self.remote_namespace.clone()
            };
            let cfg = RemoteConfig {
                provider,
                url,
                token: self.remote_token.clone(),
                database: self.remote_database.clone(),
                namespace,
            };
            cfg.validate()?;
            return Ok(Some(cfg));
        }
        if self.remote_url.is_some() {
            bail!("--remote-url requires --remote-provider");
        }
        Ok(None)
    }
}

#[derive(clap::Args, Debug, Clone)]
pub struct RunArgs {
    #[arg(
        long,
        default_value = "127.0.0.1",
        env = "MVNXCRON_BIND",
        help = "CMS bind IP. Use loopback with SSH tunnelling by default."
    )]
    pub bind: String,
    #[arg(
        long,
        default_value_t = 57321,
        env = "MVNXCRON_PORT",
        help = "CMS five-digit TCP port (10000..65535)."
    )]
    pub port: u16,
    #[arg(
        long,
        default_value_t = 300,
        env = "MVNXCRON_REMOTE_CHECK_SECS",
        help = "Seconds between lightweight remote revision polls (minimum 30)."
    )]
    pub remote_check_secs: u64,
    #[arg(
        long,
        default_value_t = 30,
        env = "MVNXCRON_INITIAL_SYNC_DELAY_SECS",
        help = "Delay in seconds before the first remote sync after daemon start."
    )]
    pub initial_sync_delay_secs: u64,
    #[arg(
        long,
        default_value_t = 4,
        env = "MVNXCRON_MAX_PARALLEL",
        help = "Maximum number of jobs running in parallel (1..64)."
    )]
    pub max_parallel: usize,
    #[arg(
        long,
        env = "MVNXCRON_NO_REMOTE_SYNC",
        help = "Disable periodic background remote polling (use local cache and manual 'mvnxcron sync' only)."
    )]
    pub no_remote_sync: bool,
    #[command(flatten)]
    pub remote: RemoteOverrideArgs,
}
impl RunArgs {
    pub fn as_args(&self) -> Vec<String> {
        let mut args = vec![
            "run".into(),
            "--bind".into(),
            self.bind.clone(),
            "--port".into(),
            self.port.to_string(),
            "--remote-check-secs".into(),
            self.remote_check_secs.to_string(),
            "--initial-sync-delay-secs".into(),
            self.initial_sync_delay_secs.to_string(),
            "--max-parallel".into(),
            self.max_parallel.to_string(),
        ];
        if self.no_remote_sync {
            args.push("--no-remote-sync".into());
        }
        args
    }
}

const SERVICE_INSTALL_EXAMPLES: &str = "\
Examples:
  # Install user service with full flags (data-dir, local-db, runtime, log file)
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" \\
    --local-db \"$HOME/.local/state/mvnxcron/cache.sqlite3\" \\
    --log-level info --log-format compact \\
    --log-file \"$HOME/.local/state/mvnxcron/daemon.log\" \\
    service install \\
    --bind 127.0.0.1 --port 57321 \\
    --remote-check-secs 300 --initial-sync-delay-secs 30 --max-parallel 4

  # Install user service with logging disabled (--no-log)
  mvnxcron --data-dir \"$HOME/.local/state/mvnxcron\" --no-log \\
    service install --bind 127.0.0.1 --port 57321

  # Install system-wide service for dedicated user 'ubuntu'
  sudo /home/ubuntu/.local/share/mise/shims/mvnxcron \\
    --data-dir /home/ubuntu/.local/state/mvnxcron \\
    service install --system --service-user ubuntu \\
    --bind 127.0.0.1 --port 57321 \\
    --remote-check-secs 300 --initial-sync-delay-secs 30 --max-parallel 4";

const SERVICE_LOGS_EXAMPLES: &str = "\
Examples:
  mvnxcron service logs -n 200
  mvnxcron service logs --follow
  sudo mvnxcron service logs --system -n 100 --follow";

#[derive(clap::Subcommand, Debug)]
pub enum ServiceAction {
    /// Install (or replace) and enable a systemd service. Linux only.
    #[command(after_long_help = SERVICE_INSTALL_EXAMPLES)]
    Install {
        #[arg(long, help = "Install a system-wide unit instead of a per-user unit.")]
        system: bool,
        #[arg(
            long,
            help = "Non-root account running a system service; required with --system."
        )]
        service_user: Option<String>,
        #[command(flatten)]
        run: RunArgs,
    },
    /// Start the existing systemd service.
    Start {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Stop the existing systemd service.
    Stop {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Restart the existing systemd service.
    Restart {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Show systemd unit state.
    Status {
        #[arg(long, help = "Inspect the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Show systemd journal logs for mvnxcron.service (Linux only).
    #[command(after_long_help = SERVICE_LOGS_EXAMPLES)]
    Logs {
        #[arg(long, help = "Inspect the system-wide unit instead of the user unit.")]
        system: bool,
        #[arg(short, long, help = "Follow log output continuously.")]
        follow: bool,
        #[arg(
            short = 'n',
            long,
            default_value_t = 100,
            help = "Number of recent log lines to show."
        )]
        lines: usize,
    },
    /// Disable and remove the unit, keeping configuration and history.
    Remove {
        #[arg(long, help = "Remove the system-wide unit instead of the user unit.")]
        system: bool,
    },
}

fn unit_dir(system: bool) -> Result<PathBuf> {
    if system {
        Ok(PathBuf::from("/etc/systemd/system"))
    } else {
        let home = std::env::var("HOME").context("HOME missing")?;
        Ok(PathBuf::from(home).join(".config/systemd/user"))
    }
}
fn systemctl(system: bool, args: &[&str]) -> Result<()> {
    let mut command = Command::new("systemctl");
    if !system {
        command.arg("--user");
    }
    let status = command
        .args(args)
        .status()
        .context("Could not execute systemctl")?;
    if !status.success() {
        bail!("systemctl {:?} failed ({status})", args);
    }
    Ok(())
}

/// Parses `loginctl show-user <user> -p Linger` output into `Some(true|false)` when recognized.
fn parse_linger_enabled(output: &str) -> Option<bool> {
    for line in output.lines() {
        let trimmed = line.trim();
        if trimmed.eq_ignore_ascii_case("yes") || trimmed.eq_ignore_ascii_case("linger=yes") {
            return Some(true);
        }
        if trimmed.eq_ignore_ascii_case("no") || trimmed.eq_ignore_ascii_case("linger=no") {
            return Some(false);
        }
    }
    None
}

fn current_username() -> Option<String> {
    if let Ok(output) = Command::new("id").arg("-un").output() {
        if output.status.success() {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if !name.is_empty() {
                return Some(name);
            }
        }
    }
    std::env::var("USER")
        .or_else(|_| std::env::var("LOGNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

/// Ensures systemd lingering is enabled for user units, printing a non-fatal warning on failure.
fn ensure_user_linger(quiet: bool) {
    let Some(user) = current_username() else {
        if !quiet {
            eprintln!(
                "Warning: could not determine current user to verify systemd lingering. Verify with: loginctl show-user \"$USER\" -p Linger"
            );
        }
        return;
    };

    let show = Command::new("loginctl")
        .args(["show-user", &user, "-p", "Linger"])
        .output();
    let parsed = match show {
        Ok(out) if out.status.success() => {
            parse_linger_enabled(&String::from_utf8_lossy(&out.stdout))
        }
        Ok(out) => {
            if !quiet {
                let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                let detail = if err.is_empty() {
                    format!("exit {}", out.status)
                } else {
                    err
                };
                eprintln!(
                    "Warning: could not check systemd lingering for user '{user}' ({detail}). Verify with: loginctl show-user {user} -p Linger (and enable with: sudo loginctl enable-linger {user})"
                );
            }
            return;
        }
        Err(err) => {
            if !quiet {
                eprintln!(
                    "Warning: could not run loginctl to check systemd lingering for user '{user}' ({err}). Verify with: loginctl show-user {user} -p Linger"
                );
            }
            return;
        }
    };

    match parsed {
        Some(true) => {}
        Some(false) => match Command::new("loginctl")
            .args(["enable-linger", &user])
            .output()
        {
            Ok(out) if out.status.success() => {
                if !quiet {
                    println!(
                        "Enabled systemd lingering for user {user} so the service stays running after logout."
                    );
                }
            }
            Ok(out) => {
                if !quiet {
                    let err = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                    let reason = if err.is_empty() {
                        format!(" ({})", out.status)
                    } else {
                        format!(" ({err})")
                    };
                    eprintln!(
                        "Warning: systemd lingering is disabled for user '{user}'{reason}. Without lingering, mvnxcron.service stops shortly after logout and does not start at boot. Enable it with: sudo loginctl enable-linger {user}"
                    );
                }
            }
            Err(err) => {
                if !quiet {
                    eprintln!(
                        "Warning: systemd lingering is disabled for user '{user}' ({err}). Without lingering, mvnxcron.service stops shortly after logout and does not start at boot. Enable it with: sudo loginctl enable-linger {user}"
                    );
                }
            }
        },
        None => {
            if !quiet {
                eprintln!(
                    "Warning: could not determine systemd lingering state for user '{user}'. Verify with: loginctl show-user {user} -p Linger (and enable with: sudo loginctl enable-linger {user})"
                );
            }
        }
    }
}
fn escape_systemd(s: &str) -> String {
    // systemd unit quoting, not shell quoting. Always wrap one process argument.
    format!(
        "\"{}\"",
        s.replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%")
            .replace('\n', "")
    )
}
fn executable(for_user: Option<&str>) -> Result<PathBuf> {
    let name = if cfg!(windows) {
        "mvnxcron.exe"
    } else {
        "mvnxcron"
    };
    let mut candidates = Vec::<PathBuf>::new();
    // For sudo-driven system services, prefer the actual service account's mise shim,
    // not root's PATH or root's mise installation.
    if let Some(user) = for_user {
        if let Ok(passwd) = fs::read_to_string("/etc/passwd") {
            if let Some(home) = passwd.lines().find_map(|line| {
                let fields: Vec<_> = line.split(':').collect();
                (fields.len() >= 6 && fields[0] == user).then(|| fields[5].to_owned())
            }) {
                candidates.push(
                    PathBuf::from(home)
                        .join(".local/share/mise/shims")
                        .join(name),
                );
            }
        }
    }
    if let Ok(base) = std::env::var("MISE_DATA_DIR") {
        candidates.push(PathBuf::from(base).join("shims").join(name));
    }
    if let Ok(home) = std::env::var("HOME") {
        candidates.push(
            PathBuf::from(home)
                .join(".local/share/mise/shims")
                .join(name),
        );
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&paths) {
            if p.to_string_lossy().contains("mise") && p.to_string_lossy().contains("shims") {
                candidates.push(p.join(name));
            }
        }
    }
    if let Some(candidate) = candidates.into_iter().find(|p| p.is_file()) {
        return Ok(candidate);
    }
    // PATH binary is preferred over current_exe if not managed through mise.
    if let Some(paths) = std::env::var_os("PATH") {
        for p in std::env::split_paths(&paths) {
            let candidate = p.join(name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    Ok(std::env::current_exe()?)
}

pub fn act(
    action: ServiceAction,
    paths: &Paths,
    explicit_dir: bool,
    log: &LogArgs,
    quiet: bool,
) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("systemd service management is only available on Linux. Run 'mvnxcron run' in a native process manager on this OS.");
    }
    match action {
        ServiceAction::Install {
            system,
            service_user,
            run,
        } => {
            if system && !explicit_dir {
                bail!(
                    "--system requires an explicit --data-dir owned and writable by --service-user"
                );
            }
            if system && service_user.as_deref().unwrap_or("").is_empty() {
                bail!("--system requires --service-user NONROOT_USER");
            }
            if let Some(ref user) = service_user {
                if !user
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
                {
                    bail!("Invalid service user");
                }
                if user == "root" {
                    bail!("Refusing to execute arbitrary cron jobs as root");
                }
            }
            if run.port < 10000 {
                bail!("CMS port must have five digits");
            }
            if run.remote.is_specified() {
                if system {
                    bail!("Do not pass --remote-* with --system (it would write root-owned secrets). Configure remote first as --service-user using 'mvnxcron remote set'.");
                }
                if let Some(cfg) = run.remote.resolve()? {
                    paths.save_secret(&cfg)?;
                }
            }
            let exe = executable(if system {
                service_user.as_deref()
            } else {
                None
            })?;
            let mut args = vec![
                "--data-dir".to_owned(),
                paths.root.to_string_lossy().to_string(),
            ];
            if let Some(ref local_db) = paths.local_db_override {
                args.push("--local-db".to_owned());
                args.push(local_db.to_string_lossy().to_string());
            }
            args.extend(log.as_args());
            args.extend(run.as_args());
            let cmd = std::iter::once(escape_systemd(&exe.to_string_lossy()))
                .chain(args.iter().map(|v| escape_systemd(v)))
                .collect::<Vec<_>>()
                .join(" ");
            let mut unit = String::from("[Unit]\nDescription=mvnxcron local-first job scheduler\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nType=simple\n");
            if let Some(user) = service_user {
                unit.push_str(&format!("User={user}\n"));
            }
            unit.push_str("Restart=on-failure\nRestartSec=5\nNoNewPrivileges=true\nUMask=0077\n");
            unit.push_str(&format!(
                "ExecStart={cmd}\n\n[Install]\nWantedBy={}\n",
                if system {
                    "multi-user.target"
                } else {
                    "default.target"
                }
            ));
            let dir = unit_dir(system)?;
            fs::create_dir_all(&dir)?;
            let path = dir.join("mvnxcron.service");
            crate::store::write_private(&path, unit.as_bytes())?;
            systemctl(system, &["daemon-reload"])?;
            systemctl(system, &["enable", "--now", "mvnxcron.service"])?;
            if !quiet {
                println!(
                    "Installed {} service at {}",
                    if system { "system" } else { "user" },
                    path.display()
                );
                println!("Executable selected: {}", exe.display());
            }
            if !system {
                ensure_user_linger(quiet);
            }
        }
        ServiceAction::Start { system } => systemctl(system, &["start", "mvnxcron.service"])?,
        ServiceAction::Stop { system } => systemctl(system, &["stop", "mvnxcron.service"])?,
        ServiceAction::Restart { system } => systemctl(system, &["restart", "mvnxcron.service"])?,
        ServiceAction::Status { system } => {
            systemctl(system, &["status", "--no-pager", "mvnxcron.service"])?
        }
        ServiceAction::Logs {
            system,
            follow,
            lines,
        } => {
            let mut cmd = Command::new("journalctl");
            if !system {
                cmd.arg("--user");
            }
            cmd.args([
                "-u",
                "mvnxcron.service",
                "-n",
                &lines.to_string(),
                "--no-pager",
            ]);
            if follow {
                cmd.arg("-f");
            }
            let status = cmd.status().context("Could not execute journalctl")?;
            if !status.success() {
                bail!("journalctl failed ({status})");
            }
        }
        ServiceAction::Remove { system } => remove_unit(system, quiet)?,
    }
    Ok(())
}

pub fn remove_unit(system: bool, quiet: bool) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let file = unit_dir(system)?.join("mvnxcron.service");
    let _ = systemctl(system, &["disable", "--now", "mvnxcron.service"]);
    if file.is_file() {
        fs::remove_file(&file)?;
        systemctl(system, &["daemon-reload"])?;
        if !quiet {
            println!("Removed unit {}", file.display());
        }
    }
    Ok(())
}

pub fn confirm_safe_root(root: &Path) -> Result<()> {
    let absolute = root.canonicalize().unwrap_or(root.to_path_buf());
    if absolute == Path::new("/")
        || absolute == Path::new("/home")
        || absolute == Path::new("/var")
        || absolute == Path::new("/tmp")
        || absolute.components().count() < 3
    {
        bail!(
            "Refusing to delete unsafe data directory: {}",
            absolute.display()
        );
    }
    if absolute
        .file_name()
        .map(|s| s.to_string_lossy() != "mvnxcron")
        .unwrap_or(true)
    {
        bail!("Refusing purge unless the data directory ends in 'mvnxcron'");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::parse_linger_enabled;

    #[test]
    fn parse_linger_enabled_recognizes_loginctl_output() {
        assert_eq!(parse_linger_enabled("Linger=yes\n"), Some(true));
        assert_eq!(parse_linger_enabled("Linger=no\n"), Some(false));
        assert_eq!(parse_linger_enabled("yes"), Some(true));
        assert_eq!(parse_linger_enabled("NO"), Some(false));
        assert_eq!(parse_linger_enabled(""), None);
        assert_eq!(parse_linger_enabled("State=active\n"), None);
    }
}
