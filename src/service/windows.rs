use super::{Operation, Startup};
use anyhow::{bail, ensure, Context, Result};
use std::{borrow::Cow, env, io::Write, path::Path, process::Command};

// The script is constant. PowerShell only registers the task; the task itself launches
// mvnxcron.exe directly, without passing the command line through a shell.
const SCHEDULER: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
$op = $env:MVNXCRON_TASK_OP
$system = $env:MVNXCRON_TASK_SCOPE -eq 'system'
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
if ($system) {
    $caller = [Security.Principal.WindowsPrincipal]::new($identity)
    if (!$caller.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run --system task management from an elevated terminal.'
    }
    $name = 'mvnxcron-system'
} else {
    $name = 'mvnxcron-' + $identity.User.Value
}

if ($op -eq 'purge-account') {
    $key = 'HKEY_LOCAL_MACHINE\SOFTWARE\mvnxcron'
    $record = [Microsoft.Win32.Registry]::GetValue($key, 'ManagedAccount', $null)
    if (!$record) { exit 0 }
    $sid, $data = $record -split '\|', 2
    if ($data -ne $env:MVNXCRON_TASK_ROOT -or (Test-Path -LiteralPath $data)) {
        Write-Warning 'Keeping service account: the registered data directory was not purged.'
        exit 0
    }
    Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.LocalAccounts\Microsoft.PowerShell.LocalAccounts.psd1')
    $user = Get-LocalUser | Where-Object { $_.Name -eq 'mvnxcron' }
    if (!$user -or $user.SID.Value -ne $sid -or $user.PrincipalSource -ne 'Local' -or
        [uint32]($user.SID.Value.Split('-')[-1]) -lt 1000 -or
        (Get-LocalGroupMember -SID 'S-1-5-32-544').SID -contains $user.SID) {
        Write-Warning 'Keeping service account: local identity or privileges changed.'
        exit 0
    }
    Remove-LocalUser -SID $user.SID
    Remove-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\mvnxcron' -Name ManagedAccount
    'Removed the installer-created mvnxcron account.'
    exit 0
}

$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
try {
    $task = $folder.GetTask($name)
} catch {
    # Only ERROR_FILE_NOT_FOUND means the task does not exist.
    if ($_.Exception.GetBaseException().HResult -ne 0x80070002) { throw }
    if ($op -eq 'remove') { exit 0 }
    if ($op -ne 'install') { throw ('Task not installed: ' + $name) }
}

if ($op -eq 'install') {
    $definition = $scheduler.NewTask(0)
    if ($system) {
        Import-Module ($PSHOME + '\Modules\Microsoft.PowerShell.LocalAccounts\Microsoft.PowerShell.LocalAccounts.psd1')
        # Literal local name, not a wildcard query or a domain account. Reject
        # reserved RIDs (including a renamed Administrator) and local admins.
        $user = Get-LocalUser | Where-Object { $_.Name -eq $env:MVNXCRON_TASK_USER }
        if (!$user.Enabled -or $user.PrincipalSource -ne 'Local' -or
            [uint32]($user.SID.Value.Split('-')[-1]) -lt 1000 -or
            (Get-LocalGroupMember -SID 'S-1-5-32-544').SID -contains $user.SID) {
            throw '--service-user must be an enabled, non-administrator local user.'
        }
        $principal = $user.SID.Translate([Security.Principal.NTAccount]).Value
        $logon = 2 # TASK_LOGON_S4U: no stored password
        $trigger = $definition.Triggers.Create(8) # TASK_TRIGGER_BOOT
    } else {
        if ($identity.User.Value -match '^S-1-5-(18|19|20)$|-500$') {
            throw 'Install a user task from a regular interactive account.'
        }
        $principal = $identity.Name
        $logon = 3 # TASK_LOGON_INTERACTIVE_TOKEN
        $trigger = $definition.Triggers.Create(9) # TASK_TRIGGER_LOGON
        $trigger.UserId = $identity.User.Value
    }
    $definition.Principal.RunLevel = 0 # TASK_RUNLEVEL_LUA, never highest privileges
    $settings = $definition.Settings
    $settings.ExecutionTimeLimit = 'PT0S'
    $settings.DisallowStartIfOnBatteries = $false
    $settings.StopIfGoingOnBatteries = $false
    $settings.MultipleInstances = 2 # TASK_INSTANCES_IGNORE_NEW
    $action = $definition.Actions.Create(0) # TASK_ACTION_EXEC
    $action.Path = $env:MVNXCRON_TASK_EXE
    $action.Arguments = $env:MVNXCRON_TASK_ARGS
    $action.WorkingDirectory = $env:MVNXCRON_TASK_ROOT
    # TASK_CREATE_OR_UPDATE: validate and register before stopping the old daemon.
    $task = $folder.RegisterTaskDefinition($name, $definition, 6, $principal, $null, $logon, $null)
}

# Stop is asynchronous. Wait for the daemon to release its lock before starting
# a replacement; otherwise IgnoreNew can silently discard the restart.
$states = 'unknown', 'disabled', 'queued', 'ready', 'running'
function Wait-TaskState($expected) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $current = $folder.GetTask($name)
        if ($current.State -in $expected) { return }
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 10)
    throw ('{0} did not {1}: state={2}, last result={3}' -f $name, $op, $states[$current.State], $current.LastTaskResult)
}
if ($op -in 'install','restart','stop','remove' -and $task.State -in 2,4) {
    $task.Stop(0)
    Wait-TaskState @(1,3)
}
switch ($op) {
    'status' {
        '{0}: {1}, account={2}, last result={3}' -f $name, $states[$task.State], $task.Definition.Principal.UserId, $task.LastTaskResult
    }
    'remove' { $folder.DeleteTask($name, 0) }
    'stop' { return }
    default {
        [void]$task.Run($null)
        Wait-TaskState @(4)
    }
}
"#;

fn scheduler(system: bool, op: &str) -> Result<Command> {
    let windows = env::var_os("SystemRoot")
        .filter(|dir| Path::new(dir).is_absolute())
        .context("Expected an absolute Windows SystemRoot")?;
    let mut command =
        Command::new(Path::new(&windows).join(r"System32\WindowsPowerShell\v1.0\powershell.exe"));
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", SCHEDULER])
        .env(
            "MVNXCRON_TASK_SCOPE",
            if system { "system" } else { "user" },
        )
        .env("MVNXCRON_TASK_OP", op);
    Ok(command)
}

fn run(command: &mut Command) -> Result<()> {
    let output = command
        .output()
        .context("Cannot launch Windows PowerShell")?;
    if !output.status.success() {
        bail!(
            "Task Scheduler failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    std::io::stdout().write_all(&output.stdout)?;
    Ok(())
}

fn local_account<'a>(user: &'a str, computer: &str) -> Result<&'a str> {
    let name = if let Some((host, name)) = user.split_once('\\') {
        ensure!(
            host == "." || (!host.is_empty() && host.eq_ignore_ascii_case(computer)),
            "--service-user must be a local Windows account"
        );
        name
    } else {
        user
    };
    ensure!(
        !name.trim().is_empty()
            && !name.contains(['\\', '/'])
            && !["SYSTEM", "LocalService", "NetworkService", "Administrator"]
                .iter()
                .any(|builtin| name.eq_ignore_ascii_case(builtin)),
        "Use a dedicated local standard account for --service-user"
    );
    Ok(name)
}

// Task Scheduler expands environment variables and task parameters even when
// quoted. Refuse substitution rather than run a different executable or argv.
fn check_literal(value: &str) -> Result<()> {
    let variable = value.matches('%').nth(1).is_some();
    let parameter = value.split("$(").skip(1).any(|tail| {
        tail.get(..3).is_some_and(|s| s.eq_ignore_ascii_case("Arg"))
            && tail[3..].starts_with(|c: char| c.is_ascii_digit())
    });
    ensure!(!variable && !parameter, "Windows Task Scheduler expands %variables% and $(ArgN); use literal paths and arguments without these patterns");
    Ok(())
}

fn task_path(path: &Path) -> Result<Cow<'_, str>> {
    let path = path.to_str().context("Task paths must be Unicode")?;
    check_literal(path)?;
    // current_exe/canonicalize may return extended-length Win32 paths.
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        if let Some(unc) = rest.strip_prefix(r"UNC\") {
            return Ok(Cow::Owned(format!(r"\\{unc}")));
        }
        ensure!(
            rest.as_bytes().get(1..3) == Some(b":\\"),
            "Task paths must use drive letters or UNC shares"
        );
        return Ok(Cow::Borrowed(rest));
    }
    Ok(Cow::Borrowed(path))
}

fn arguments(args: &[String]) -> Result<String> {
    let mut line = String::new();
    for arg in args {
        if !line.is_empty() {
            line.push(' ');
        }
        line.push('"');
        // Windows argv parsing: double backslashes before a quote (including
        // the closing delimiter), plus one to escape a literal quote.
        let mut slashes = 0;
        for ch in arg.chars() {
            if ch == '"' {
                line.extend(std::iter::repeat_n('\\', slashes + 1));
            }
            line.push(ch);
            slashes = if ch == '\\' { slashes + 1 } else { 0 };
        }
        line.extend(std::iter::repeat_n('\\', slashes));
        line.push('"');
    }
    check_literal(&line)?;
    Ok(line)
}

pub(super) fn install(startup: &Startup) -> Result<()> {
    let mut command = scheduler(startup.user.is_some(), "install")?;
    if let Some(user) = &startup.user {
        ensure!(
            startup.root.is_dir(),
            "Create a private --data-dir writable by the service account first"
        );
        let computer = env::var("COMPUTERNAME").context("COMPUTERNAME missing")?;
        command.env("MVNXCRON_TASK_USER", local_account(user, &computer)?);
    }
    command
        .env("MVNXCRON_TASK_EXE", task_path(&startup.exe)?.as_ref())
        .env("MVNXCRON_TASK_ROOT", task_path(&startup.root)?.as_ref())
        .env("MVNXCRON_TASK_ARGS", arguments(&startup.args)?);
    run(&mut command)
}

pub(super) fn purge_account(root: &Path) -> Result<()> {
    let mut command = scheduler(true, "purge-account")?;
    command.env(
        "MVNXCRON_TASK_ROOT",
        task_path(root)?.trim_end_matches('\\'),
    );
    run(&mut command)
}

pub(super) fn manage(system: bool, op: Operation) -> Result<()> {
    let action = match op {
        Operation::Start => "start",
        Operation::Stop => "stop",
        Operation::Restart => "restart",
        Operation::Status => "status",
        Operation::Remove => "remove",
    };
    run(&mut scheduler(system, action)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_windows_argv_without_shell_escaping() {
        let args = ["", r"C:\Đường dẫn\", r#"a\"b"#, r#"a"b"#, "& 'x' $HOME;"].map(String::from);
        assert_eq!(
            arguments(&args).unwrap(),
            r#""" "C:\Đường dẫn\\" "a\\\"b" "a\"b" "& 'x' $HOME;""#
        );
    }

    #[test]
    fn converts_verbatim_paths_without_losing_the_unc_share() {
        assert_eq!(
            task_path(Path::new(r"\\?\C:\A B\app.exe")).unwrap(),
            r"C:\A B\app.exe"
        );
        assert_eq!(
            task_path(Path::new(r"\\?\UNC\server\share\app.exe")).unwrap(),
            r"\\server\share\app.exe"
        );
        assert!(task_path(Path::new(r"\\?\Volume{abc}\app.exe")).is_err());
    }

    #[test]
    fn prevents_task_scheduler_substitution() {
        assert!(arguments(&["$(Arg0)".into()]).is_err());
        assert!(task_path(Path::new(r"C:\%TEMP%\app.exe")).is_err());
        assert!(arguments(&["100%".into()]).is_ok());
    }

    #[test]
    fn boot_account_is_scoped_to_the_local_machine() {
        for name in ["runner", r".\runner", r"Desktop\runner"] {
            assert_eq!(local_account(name, "DESKTOP").unwrap(), "runner");
        }
        for name in [
            "System",
            r".\ADMINISTRATOR",
            r"NT AUTHORITY\SYSTEM",
            r"DOMAIN\runner",
            r".\",
            r".\a\b",
        ] {
            assert!(local_account(name, "DESKTOP").is_err());
        }
    }
}
