use crate::store::Paths;
use anyhow::{bail, Context, Result};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

#[derive(clap::Args, Debug, Clone)]
pub struct RunArgs {
    #[arg(
        long,
        default_value = "127.0.0.1",
        help = "CMS bind IP. Use loopback with SSH tunnelling by default."
    )]
    pub bind: String,
    #[arg(
        long,
        default_value_t = 57321,
        help = "CMS five-digit TCP port (10000..65535)."
    )]
    pub port: u16,
    #[arg(
        long,
        default_value_t = 300,
        help = "Seconds between lightweight remote revision polls (minimum 30)."
    )]
    pub remote_check_secs: u64,
    #[arg(
        long,
        default_value_t = 30,
        help = "Delay in seconds before the first remote sync after daemon start."
    )]
    pub initial_sync_delay_secs: u64,
    #[arg(
        long,
        default_value_t = 4,
        help = "Maximum number of jobs running in parallel (1..64)."
    )]
    pub max_parallel: usize,
}
impl RunArgs {
    pub fn as_args(&self) -> Vec<String> {
        vec![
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
        ]
    }
}

#[derive(clap::Subcommand, Debug)]
pub enum ServiceAction {
    /// Install (or replace) and enable a systemd service. Linux only.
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
        #[arg(long)]
        system: bool,
    },
    /// Stop the existing systemd service.
    Stop {
        #[arg(long)]
        system: bool,
    },
    /// Restart the existing systemd service.
    Restart {
        #[arg(long)]
        system: bool,
    },
    /// Show systemd unit state.
    Status {
        #[arg(long)]
        system: bool,
    },
    /// Disable and remove the unit, keeping configuration and history.
    Remove {
        #[arg(long)]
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

pub fn act(action: ServiceAction, paths: &Paths, explicit_dir: bool) -> Result<()> {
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
            let exe = executable(if system {
                service_user.as_deref()
            } else {
                None
            })?;
            let mut args = vec![
                "--data-dir".to_owned(),
                paths.root.to_string_lossy().to_string(),
            ];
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
            println!(
                "Installed {} service at {}",
                if system { "system" } else { "user" },
                path.display()
            );
            println!("Executable selected: {}", exe.display());
        }
        ServiceAction::Start { system } => systemctl(system, &["start", "mvnxcron.service"])?,
        ServiceAction::Stop { system } => systemctl(system, &["stop", "mvnxcron.service"])?,
        ServiceAction::Restart { system } => systemctl(system, &["restart", "mvnxcron.service"])?,
        ServiceAction::Status { system } => {
            systemctl(system, &["status", "--no-pager", "mvnxcron.service"])?
        }
        ServiceAction::Remove { system } => remove_unit(system)?,
    }
    Ok(())
}

pub fn remove_unit(system: bool) -> Result<()> {
    if !cfg!(target_os = "linux") {
        return Ok(());
    }
    let file = unit_dir(system)?.join("mvnxcron.service");
    let _ = systemctl(system, &["disable", "--now", "mvnxcron.service"]);
    if file.is_file() {
        fs::remove_file(&file)?;
        systemctl(system, &["daemon-reload"])?;
        println!("Removed unit {}", file.display());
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
