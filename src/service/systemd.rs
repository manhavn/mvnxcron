use super::*;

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
            .replace('$', "$$")
    )
}
pub(super) fn executable(for_user: Option<&str>) -> Result<PathBuf> {
    let name = "mvnxcron";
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

pub(super) fn install(startup: &Startup, quiet: bool) -> Result<()> {
    let system = startup.user.is_some();
    let cmd = std::iter::once(escape_systemd(&startup.exe.to_string_lossy()))
        .chain(startup.args.iter().map(|v| escape_systemd(v)))
        .collect::<Vec<_>>()
        .join(" ");
    let mut unit = String::from("[Unit]\nDescription=mvnxcron local-first job scheduler\nAfter=network-online.target\nWants=network-online.target\n\n[Service]\nType=simple\n");
    if let Some(user) = &startup.user {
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
    systemctl(system, &["enable", "mvnxcron.service"])?;
    systemctl(system, &["restart", "mvnxcron.service"])?;
    if !system {
        ensure_user_linger(quiet);
    }
    Ok(())
}

pub(super) fn journal(system: bool, follow: bool, lines: usize) -> Result<()> {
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
    Ok(())
}

pub(super) fn manage(system: bool, op: Operation) -> Result<()> {
    match op {
        Operation::Start => systemctl(system, &["start", "mvnxcron.service"]),
        Operation::Stop => systemctl(system, &["stop", "mvnxcron.service"]),
        Operation::Restart => systemctl(system, &["restart", "mvnxcron.service"]),
        Operation::Status => systemctl(system, &["status", "--no-pager", "mvnxcron.service"]),
        Operation::Remove => {
            let file = unit_dir(system)?.join("mvnxcron.service");
            if file.try_exists()? {
                systemctl(system, &["disable", "--now", "mvnxcron.service"])?;
                fs::remove_file(file)?;
                systemctl(system, &["daemon-reload"])?;
            }
            Ok(())
        }
    }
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
