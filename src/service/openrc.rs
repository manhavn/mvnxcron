use super::{Operation, Startup};
use anyhow::{bail, Context, Result};
use std::{env, fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command};

const MARKER: &str = "# Managed by mvnxcron";
const LEGACY_MARKER: &str = "# Managed by xcron-alpine-install-system.sh";

fn config(system: bool) -> Result<PathBuf> {
    if system {
        return Ok(PathBuf::from("/etc"));
    }
    if super::unix_uid(None)? == 0 {
        bail!("Use a non-root OpenRC user session or install with --system");
    }
    let runtime = env::var_os("XDG_RUNTIME_DIR").context(
        "OpenRC user services need XDG_RUNTIME_DIR and an OpenRC user session (Alpine 3.22+)",
    )?;
    if !PathBuf::from(runtime).is_dir() {
        bail!("XDG_RUNTIME_DIR must point to your user session directory");
    }
    let base = match env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").context("HOME missing")?).join(".config"),
    };
    Ok(base.join("rc"))
}

fn managed(dir: &std::path::Path) -> Result<Option<PathBuf>> {
    let path = dir.join("init.d/mvnxcron");
    if !path.try_exists()? {
        return Ok(None);
    }
    let script = fs::read_to_string(&path)?;
    if !matches!(script.lines().nth(1), Some(MARKER | LEGACY_MARKER)) {
        bail!("Refusing to modify unmanaged service {}", path.display());
    }
    Ok(Some(path))
}

fn rc(system: bool, tool: &str, args: &[&str]) -> Result<()> {
    let mut cmd = Command::new(tool);
    if !system {
        cmd.arg("-U");
    }
    let result = cmd
        .args(args)
        .status()
        .with_context(|| format!("Starting {tool}"))?;
    if !result.success() {
        bail!("{tool} {args:?} failed ({result})");
    }
    Ok(())
}

fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn script(startup: &Startup) -> Result<String> {
    // OpenRC's default supervise_start evals command_args. Pass literal argv instead.
    let mut script = format!("#!/sbin/openrc-run\n{MARKER}\ndescription=\"mvnxcron job scheduler\"\nsupervisor=supervise-daemon\n");
    if startup.user.is_some() {
        script.push_str("depend() { need localmount; use net; }\n");
    }
    script.push_str("start() {\n    supervise-daemon \"$RC_SVCNAME\" --start --umask 0077 --no-new-privs --respawn-delay 5 --respawn-max 5 --respawn-period 60");
    if let Some(user) = &startup.user {
        script.push_str(" --user ");
        script.push_str(&quote(user));
    }
    script.push(' ');
    script.push_str(&quote(
        startup.exe.to_str().context("Invalid executable path")?,
    ));
    script.push_str(" --");
    for arg in &startup.args {
        script.push(' ');
        script.push_str(&quote(arg));
    }
    script.push_str("\n}\n");
    Ok(script)
}

pub(super) fn install(startup: &Startup) -> Result<()> {
    let system = startup.user.is_some();
    let dir = config(system)?;
    managed(&dir)?;
    fs::create_dir_all(dir.join("init.d"))?;
    fs::create_dir_all(dir.join("runlevels/default"))?;
    let path = dir.join("init.d/mvnxcron");
    crate::store::write_private(&path, script(startup)?.as_bytes())?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    // A freshly created user init.d can be absent from the cached dependency tree.
    rc(system, "/sbin/rc-update", &["-u"])?;
    rc(system, "/sbin/rc-update", &["add", "mvnxcron", "default"])?;
    rc(system, "/sbin/rc-service", &["mvnxcron", "restart"])
}

pub(super) fn manage(system: bool, op: Operation) -> Result<()> {
    let dir = config(system)?;
    let Some(path) = managed(&dir)? else {
        if op == Operation::Remove {
            return Ok(());
        }
        bail!("No mvnxcron service installed in {}", dir.display());
    };
    let action = match op {
        Operation::Start => "start",
        Operation::Stop | Operation::Remove => "stop",
        Operation::Restart => "restart",
        Operation::Status => "status",
    };
    rc(system, "/sbin/rc-service", &["mvnxcron", action])?;
    if op == Operation::Remove {
        if dir.join("runlevels/default/mvnxcron").is_symlink() {
            rc(system, "/sbin/rc-update", &["del", "mvnxcron", "default"])?;
        }
        fs::remove_file(path)?;
        rc(system, "/sbin/rc-update", &["-u"])?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_arguments_survive_openrc_without_expansion() {
        let path = "/tmp/a  b's $HOME; $(exit 2) *";
        let out = Command::new("/bin/sh")
            .arg("-c")
            .arg(format!("printf '%s\\n' {}", quote(path)))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(String::from_utf8(out.stdout).unwrap(), format!("{path}\n"));
    }
}
