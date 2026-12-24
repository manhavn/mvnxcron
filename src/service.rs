use crate::{
    model::{RemoteConfig, RemoteProvider},
    store::Paths,
};
use anyhow::{bail, Context, Result};
#[cfg(unix)]
use std::process::Command;
use std::{
    fs,
    path::{Path, PathBuf},
};

#[cfg(any(target_os = "macos", all(test, unix)))]
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
mod launchd;
#[cfg(target_os = "linux")]
mod openrc;
#[cfg(any(windows, test))]
#[cfg_attr(not(windows), allow(dead_code))]
mod windows;

#[cfg(target_os = "macos")]
use launchd as platform;
#[cfg(windows)]
use windows as platform;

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
  # Current user (systemd, OpenRC user default runlevel, macOS GUI or Windows logon)
  mvnxcron service install

  # Windows system task (elevated PowerShell, existing local standard account)
  mvnxcron --data-dir C:\\ProgramData\\mvnxcron service install --system --service-user runner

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
  sudo mvnxcron --data-dir /var/lib/mvnxcron service logs --system -n 100 --follow";

#[derive(clap::Subcommand, Debug)]
pub enum ServiceAction {
    /// Install, enable and start the native service at user login or system boot.
    #[command(after_long_help = SERVICE_INSTALL_EXAMPLES)]
    Install {
        #[arg(long, help = "Start at system boot instead of user login.")]
        system: bool,
        #[arg(
            long,
            requires = "system",
            help = "Unprivileged service account (Windows: local standard user); required with --system."
        )]
        service_user: Option<String>,
        #[command(flatten)]
        run: RunArgs,
    },
    /// Start the installed service.
    Start {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Stop the installed service.
    Stop {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Restart the installed service.
    Restart {
        #[arg(long, help = "Manage the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Show native service state.
    Status {
        #[arg(long, help = "Inspect the system-wide unit instead of the user unit.")]
        system: bool,
    },
    /// Read the systemd journal or the daemon log (--log-file or <data-dir>/daemon.log).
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Operation {
    Start,
    Stop,
    Restart,
    Status,
    Remove,
}

struct Startup {
    exe: PathBuf,
    args: Vec<String>,
    user: Option<String>,
    root: PathBuf,
}

#[cfg(unix)]
fn unix_uid(user: Option<&str>) -> Result<u32> {
    let out = Command::new("/usr/bin/id").arg("-u").args(user).output()?;
    if !out.status.success() {
        bail!(
            "Cannot resolve account: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(std::str::from_utf8(&out.stdout)?.trim().parse()?)
}

#[cfg(unix)]
fn check_account(user: &str, root: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    if user.starts_with('-')
        || !user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
    {
        bail!("Invalid service user");
    }
    let uid = unix_uid(Some(user))?;
    if uid == 0 {
        bail!("Refusing to execute arbitrary cron jobs as root");
    }
    let dir =
        fs::metadata(root).with_context(|| format!("Create {} as {user} first", root.display()))?;
    if !dir.is_dir() || dir.uid() != uid || dir.mode() & 0o700 != 0o700 {
        bail!("--data-dir must be owned and writable by {user}");
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn uses_openrc() -> bool {
    !Path::new("/run/systemd/system").is_dir() && Path::new("/sbin/openrc-run").is_file()
}

fn uses_journal() -> bool {
    #[cfg(target_os = "linux")]
    return !uses_openrc();
    #[cfg(not(target_os = "linux"))]
    false
}

#[cfg(target_os = "linux")]
mod systemd;

fn absolute(path: &Path) -> Result<PathBuf> {
    let path = std::path::absolute(path)?;
    if path
        .to_str()
        .context("Service paths must be valid UTF-8")?
        .contains(['\r', '\n'])
    {
        bail!("Service paths cannot contain newlines");
    }
    Ok(path)
}

fn prepare(paths: &Paths, log: &LogArgs, run: &RunArgs, user: Option<String>) -> Result<Startup> {
    let root = absolute(&paths.root)?;
    if let Some(account) = user.as_deref() {
        if run.remote.is_specified() {
            bail!("Configure remote first as --service-user using 'mvnxcron remote set', not --remote-* with --system");
        }
        if account.trim().is_empty() {
            bail!("--system requires --service-user NONROOT_USER");
        }
        #[cfg(unix)]
        check_account(account, &root)?;
    }
    crate::daemon::listen_addr(&run.bind, run.port, run.remote_check_secs, run.max_parallel)?;
    #[cfg(target_os = "linux")]
    let exe = if uses_openrc() {
        std::env::current_exe()?
    } else {
        systemd::executable(user.as_deref())?
    };
    #[cfg(not(target_os = "linux"))]
    let exe = std::env::current_exe()?;
    let exe = absolute(&exe)?;
    let mut args = vec!["--data-dir".to_owned(), root.to_string_lossy().into_owned()];
    if let Some(db) = &paths.local_db_override {
        args.push("--local-db".into());
        args.push(absolute(db)?.to_string_lossy().into_owned());
    }
    let mut log = log.clone();
    log.log_file = match &log.log_file {
        Some(path) => Some(absolute(path)?),
        None if !uses_journal() => Some(root.join("daemon.log")),
        None => None,
    };
    args.extend(log.as_args());
    args.extend(run.as_args());
    Ok(Startup {
        exe,
        args,
        user,
        root,
    })
}

pub fn act(
    action: ServiceAction,
    paths: &Paths,
    explicit_dir: bool,
    log: &LogArgs,
    quiet: bool,
) -> Result<()> {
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
            if system && service_user.is_none() {
                bail!("--system requires --service-user NONROOT_USER");
            }
            let startup = prepare(paths, log, &run, service_user)?;
            if let Some(cfg) = run.remote.resolve()? {
                paths.save_secret(&cfg)?;
            } else if !system && !paths.root.try_exists()? {
                paths.ensure()?;
            }
            #[cfg(target_os = "linux")]
            if uses_openrc() {
                openrc::install(&startup)?;
            } else {
                systemd::install(&startup, quiet)?;
            }
            #[cfg(any(target_os = "macos", windows))]
            platform::install(&startup)?;
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            bail!("Native services are unsupported on this OS");
            if !quiet {
                println!(
                    "Installed {} service. Executable: {}. Data: {}",
                    if system { "system" } else { "user" },
                    startup.exe.display(),
                    startup.root.display()
                );
            }
            Ok(())
        }
        ServiceAction::Start { system } => manage(system, Operation::Start),
        ServiceAction::Stop { system } => manage(system, Operation::Stop),
        ServiceAction::Restart { system } => manage(system, Operation::Restart),
        ServiceAction::Status { system } => manage(system, Operation::Status),
        ServiceAction::Logs {
            system,
            follow,
            lines,
        } => {
            #[cfg(target_os = "linux")]
            if uses_journal() && log.log_file.is_none() {
                return systemd::journal(system, follow, lines);
            }
            if system && !explicit_dir && log.log_file.is_none() {
                bail!("Specify the system service's --data-dir or --log-file");
            }
            let default = paths.root.join("daemon.log");
            file_logs(log.log_file.as_deref().unwrap_or(&default), lines, follow)
        }
        ServiceAction::Remove { system } => remove_unit(system, quiet),
    }
}

fn manage(system: bool, op: Operation) -> Result<()> {
    #[cfg(target_os = "linux")]
    if uses_openrc() {
        openrc::manage(system, op)
    } else {
        systemd::manage(system, op)
    }
    #[cfg(any(target_os = "macos", windows))]
    {
        platform::manage(system, op)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
    {
        bail!("Native services are unsupported on this OS")
    }
}

pub fn remove_unit(system: bool, quiet: bool) -> Result<()> {
    manage(system, Operation::Remove)?;
    if !quiet {
        println!("Removed {} service", if system { "system" } else { "user" });
    }
    Ok(())
}

#[cfg(unix)]
pub fn unix_account_cleanup(root: &Path, action: &str) -> Result<()> {
    if Path::new("/etc/mvnxcron-system-account").try_exists()? {
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                include_str!("../scripts/xcron-system-account.sh"),
                "mvnxcron",
                action,
            ])
            .arg(root)
            .status()?;
        if !status.success() {
            bail!("Service account cleanup failed ({status})");
        }
    }
    Ok(())
}

/// Called only after the system registration and its state have been removed.
pub fn purge_account(root: &Path) -> Result<()> {
    #[cfg(unix)]
    unix_account_cleanup(root, "purge")?;
    #[cfg(windows)]
    windows::purge_account(root)?;
    Ok(())
}

fn seek_tail(
    file: &mut (impl std::io::Read + std::io::Seek),
    mut lines: usize,
) -> std::io::Result<()> {
    use std::io::SeekFrom;
    let end = file.seek(SeekFrom::End(0))?;
    if lines == 0 {
        return Ok(());
    }
    let mut buf = [0u8; 8192];
    let mut pos = end;
    while pos > 0 {
        let size = pos.min(buf.len() as u64) as usize;
        pos -= size as u64;
        file.seek(SeekFrom::Start(pos))?;
        file.read_exact(&mut buf[..size])?;
        for i in (0..size).rev() {
            if buf[i] == b'\n' && pos + i as u64 + 1 != end {
                lines -= 1;
                if lines == 0 {
                    file.seek(SeekFrom::Start(pos + i as u64 + 1))?;
                    return Ok(());
                }
            }
        }
    }
    file.rewind()
}

fn file_logs(path: &Path, lines: usize, follow: bool) -> Result<()> {
    use std::io::{Seek, Write};
    let mut file =
        fs::File::open(path).with_context(|| format!("Opening daemon log {}", path.display()))?;
    seek_tail(&mut file, lines)?;
    let mut output = std::io::stdout().lock();
    loop {
        std::io::copy(&mut file, &mut output)?;
        output.flush()?;
        if !follow {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(500));
        if file.metadata()?.len() < file.stream_position()? {
            file.rewind()?;
        }
    }
}

pub fn confirm_safe_root(root: &Path) -> Result<PathBuf> {
    let absolute = match root.canonicalize() {
        Ok(path) => path,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => std::path::absolute(root)?,
        Err(e) => return Err(e.into()),
    };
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
    Ok(absolute)
}

#[cfg(test)]
mod tests {
    use std::io::{Cursor, Read};

    #[test]
    fn startup_uses_absolute_paths_and_excludes_remote_secrets() {
        use super::*;
        use clap::Parser;
        let cli = crate::Cli::try_parse_from([
            "mvnxcron",
            "--data-dir",
            "private state",
            "--local-db",
            "local cache.db",
            "--log-file",
            "service log",
            "service",
            "install",
            "--port",
            "54321",
            "--remote-provider",
            "sqlite",
            "--remote-url",
            "sqlite://secret.db",
            "--remote-token",
            "secret-token",
            "--no-remote-sync",
        ])
        .unwrap();
        let crate::Commands::Service {
            action: ServiceAction::Install { run, .. },
        } = cli.command
        else {
            panic!("expected service install");
        };
        let paths = Paths::new(cli.data_dir)
            .unwrap()
            .with_local_db(cli.local_db);
        let spec = prepare(&paths, &cli.log, &run, None).unwrap();
        assert!(spec.exe.is_absolute());
        assert!(!spec.args.iter().any(|s| s.contains("secret")));
        let parsed =
            crate::Cli::try_parse_from(std::iter::once("mvnxcron".to_owned()).chain(spec.args))
                .unwrap();
        assert!(parsed.data_dir.unwrap().is_absolute());
        assert!(parsed.local_db.unwrap().is_absolute());
        assert!(parsed.log.log_file.unwrap().is_absolute());
        let crate::Commands::Run(run) = parsed.command else {
            panic!("expected daemon")
        };
        assert_eq!(run.port, 54321);
        assert!(run.no_remote_sync);
    }

    #[test]
    fn tail_handles_crlf_partial_lines_and_block_boundaries() {
        for (input, n, expected) in [
            ("one\r\ntwo\r\nthree\r\n", 2, "two\r\nthree\r\n"),
            ("one\ntwo", 1, "two"),
            ("one\n", 0, ""),
            ("one\n", 10, "one\n"),
            ("", 1, ""),
        ] {
            let mut file = Cursor::new(input);
            super::seek_tail(&mut file, n).unwrap();
            let mut result = String::new();
            file.read_to_string(&mut result).unwrap();
            assert_eq!(result, expected);
        }
        let mut file = Cursor::new(format!("skip\n{}\n", "x".repeat(8192)));
        super::seek_tail(&mut file, 1).unwrap();
        assert_eq!(file.position(), 5);
    }
}
