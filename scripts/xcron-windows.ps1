# Shared by the Windows entry points. Requires 64-bit Windows PowerShell 5.1+.
[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('install','uninstall')][string]$Action,
    [switch]$System,
    [switch]$Root,
    [string]$ServiceUser = $env:MVNXCRON_SERVICE_USER,
    [string]$DataDir = $env:MVNXCRON_DATA_DIR,
    [string]$RemoteFile = $env:MVNXCRON_REMOTE_FILE,
    [switch]$Purge,
    [switch]$Help
)
$ErrorActionPreference = 'Stop'
if ($Help) {
    $suffix = if ($Root) { '-root' } elseif ($System) { '-system' } else { '' }
    Write-Output "Usage: .\xcron-windows-$Action$suffix.ps1 [-DataDir DIR]"
    if ($Root) {
        Write-Output '  Boot task running mvnxcron.exe as SYSTEM (jobs requiring system privileges). Run elevated.'
    } elseif ($System) {
        Write-Output '  -ServiceUser USER  Local standard account. Run elevated.'
        if ($Action -eq 'install') { Write-Output '  Creates mvnxcron if missing. Other account names must already exist.' }
    }
    if ($Action -eq 'install') {
        Write-Output '  -RemoteFile FILE   Import remote JSON. Otherwise keep existing config or default to SQLite.'
        Write-Output '  MVNXCRON_REMOTE_PROVIDER=none disables background sync. Other MVNXCRON_* options follow the CLI.'
    } else {
        Write-Output '  -Purge             Delete the registered mvnxcron data directory. Default: preserve it.'
        if ($System) { Write-Output '                     Also remove the account if this installer created it.' }
    }
    Write-Output 'Set MVNXCRON_BIN to a stable executable if mvnxcron.exe is not on PATH.'
    return
}
if ($Root -and $System) { throw 'Use either -Root or -System, not both.' }
if ($Root -and $ServiceUser) { throw '-ServiceUser cannot be used with the root script.' }
if ($env:OS -ne 'Windows_NT' -or ![Environment]::Is64BitProcess) {
    throw 'Use 64-bit PowerShell on Windows.'
}
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$elevated = [Security.Principal.WindowsPrincipal]::new($identity).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (($System -or $Root) -and !$elevated) {
    $message = if ($Root) { 'Run the root script from an elevated terminal.' } else { 'Run the system script from an elevated terminal.' }
    throw $message
}
if ($env:MVNXCRON_BIN) {
    $exe = (Get-Item -LiteralPath $env:MVNXCRON_BIN).FullName
} else {
    $exe = (Get-Command mvnxcron.exe -CommandType Application).Source
}
if (![IO.File]::Exists($exe) -or [IO.Path]::GetExtension($exe) -ne '.exe') { throw 'Set MVNXCRON_BIN to mvnxcron.exe.' }

# The task registration, not the invoking administrator's profile, identifies the state.
$name = if ($Root) { 'mvnxcron-root' } elseif ($System) { 'mvnxcron-system' } else { 'mvnxcron-' + $identity.User.Value }
$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
$task = $null
try { $task = $folder.GetTask($name) } catch {
    if ($_.Exception.GetBaseException().HResult -ne 0x80070002) { throw }
}
if ($task) {
    $definition = $task.Definition
    $command = $definition.Actions.Item(1)
    if ($definition.Actions.Count -ne 1 -or $command.Type -ne 0 -or
        $command.Arguments -notmatch '^"--data-dir" "([^"]+)" ') {
        throw "Unexpected task definition: $name"
    }
    if ($Root) {
        $principal = $definition.Principal.UserId
        $principalSid = if ($principal -match '^S-1-') {
            [Security.Principal.SecurityIdentifier]::new($principal)
        } else {
            [Security.Principal.NTAccount]::new($principal).Translate([Security.Principal.SecurityIdentifier])
        }
        if ($principalSid.Value -ne 'S-1-5-18') {
            throw 'Task principal is not SYSTEM; refusing to manage the root task.'
        }
    }
    $registered = $Matches[1]
    if ($DataDir -and [IO.Path]::GetFullPath($DataDir).TrimEnd('\') -ne $registered.TrimEnd('\')) {
        throw 'Data directory does not match the installed task.'
    }
    $DataDir = $registered
} elseif ($Purge) {
    throw 'Cannot identify the installed task; refusing to purge.'
}
if (!$DataDir) {
    $base = if ($Root -or $System) { $env:ProgramData } else { $env:LOCALAPPDATA }
    $leaf = if ($Root) { 'mvnxcron-root' } else { 'mvnxcron' }
    $DataDir = Join-Path $base $leaf
}
if ($DataDir -notmatch '^[a-z]:[\\/]') { throw 'Use an absolute local data directory.' }
$DataDir = [IO.Path]::GetFullPath($DataDir).TrimEnd('\')
if ($DataDir.Length -le 2 -or $DataDir -in @($env:USERPROFILE, $env:ProgramData, $env:LOCALAPPDATA, $env:SystemRoot)) {
    throw 'Use a dedicated private data directory.'
}

function New-ServicePassword {
    # S4U needs no stored logon password. Give the local account an unknown
    # random password, not a blank password or one shared by installations.
    $random = [Security.Cryptography.RandomNumberGenerator]::Create()
    $bytes = [byte[]]::new(32)
    $password = [Security.SecureString]::new()
    try {
        $random.GetBytes($bytes)
        foreach ($ch in ('aA7!' + [Convert]::ToBase64String($bytes)).ToCharArray()) {
            $password.AppendChar($ch)
        }
        $password.MakeReadOnly()
        return $password
    } finally {
        [Array]::Clear($bytes, 0, $bytes.Length)
        $random.Dispose()
    }
}

function New-ServiceAccount {
    if (!$System -or $Action -ne 'install' -or $task -or $ServiceUser -ne 'mvnxcron') {
        throw "Unknown service account: $ServiceUser. Only the default mvnxcron account is created on first install."
    }
    $password = New-ServicePassword
    try {
        $created = New-LocalUser -Name 'mvnxcron' -Description 'mvnxcron scheduled jobs' `
            -Password $password -PasswordNeverExpires -UserMayNotChangePassword
        Write-Host 'Created local service account mvnxcron.'
        return $created
    } finally {
        $password.Dispose()
    }
}

if ($Action -eq 'install' -and $RemoteFile -and !(Test-Path -LiteralPath $RemoteFile -PathType Leaf)) {
    throw "Cannot read $RemoteFile"
}
if ($Root) {
    $runner = [Security.Principal.SecurityIdentifier]::new('S-1-5-18')
} elseif ($System -and ($Action -eq 'install' -or $ServiceUser -or $Purge)) {
    $registeredSid = $null
    $created = $false
    if ($task) {
        $principal = $definition.Principal.UserId
        $registeredSid = if ($principal -match '^S-1-') {
            [Security.Principal.SecurityIdentifier]::new($principal)
        } else {
            [Security.Principal.NTAccount]::new($principal).Translate([Security.Principal.SecurityIdentifier])
        }
    }
    if (!$ServiceUser -and $registeredSid) {
        $account = Get-LocalUser -SID $registeredSid
    } else {
        if (!$ServiceUser) { $ServiceUser = 'mvnxcron' }
        if ($ServiceUser.Contains('\')) {
            $hostName, $ServiceUser = $ServiceUser.Split('\', 2)
            if ($hostName -notin @('.', $env:COMPUTERNAME)) { throw 'Use a local Windows account.' }
        }
        $account = Get-LocalUser | Where-Object { $_.Name -eq $ServiceUser }
        if (!$account) {
            $account = New-ServiceAccount
            $created = $true
        }
    }
    if (!$account -or !$account.Enabled -or $account.PrincipalSource -ne 'Local' -or
        [uint32]($account.SID.Value.Split('-')[-1]) -lt 1000 -or
        (Get-LocalGroupMember -SID 'S-1-5-32-544').SID -contains $account.SID) {
        throw 'The service account must be an enabled local standard account, not a built-in account or administrator.'
    }
    if ($registeredSid -and $account.SID -ne $registeredSid) { throw 'Service account does not match the installed task.' }
    $ServiceUser = $account.Name
    $runner = $account.SID
    if ($Action -eq 'install' -and $ServiceUser -eq 'mvnxcron') {
        # Do not trust files in the service-writable directory. Refresh the path
        # on reinstall only if the local SID still matches the creation record.
        $key = 'HKEY_LOCAL_MACHINE\SOFTWARE\mvnxcron'
        $old = [Microsoft.Win32.Registry]::GetValue($key, 'ManagedAccount', $null)
        if ($created -or ($old -and ($old -split '\|', 2)[0] -eq $runner.Value)) {
            [Microsoft.Win32.Registry]::SetValue($key, 'ManagedAccount', "$($runner.Value)|$DataDir")
        }
    }
} else {
    $runner = $identity.User
}

function Initialize-State {
    $dir = [IO.DirectoryInfo]::new($DataDir)
    if ($dir.Exists) {
        if ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) { throw 'State directory must not be a junction or symlink.' }
        $owner = (Get-Acl -LiteralPath $DataDir).GetOwner([Security.Principal.SecurityIdentifier])
        if ($owner.Value -notin @($runner.Value, $identity.User.Value, 'S-1-5-32-544', 'S-1-5-18')) {
            throw "Untrusted owner of $DataDir"
        }
        if (!(Test-Path -LiteralPath "$DataDir\daemon.lock" -PathType Leaf) -and
            !(Test-Path -LiteralPath "$DataDir\cache.sqlite3" -PathType Leaf) -and
            !(Test-Path -LiteralPath "$DataDir\remote.secret.json" -PathType Leaf) -and
            (Get-ChildItem -LiteralPath $DataDir -Force | Select-Object -First 1)) {
            throw "Not an empty or existing mvnxcron directory: $DataDir"
        }
    }
    # Protect secrets before remote set. Use well-known SIDs on localized Windows.
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $sids = @('S-1-5-18', 'S-1-5-32-544')
    if ($runner.Value -notin $sids) { $sids += $runner.Value }
    foreach ($sid in $sids) {
        $rights = if ($sid -eq $runner.Value -and $System) { 'Modify' } else { 'FullControl' }
        $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new($sid), $rights, 'ContainerInherit, ObjectInherit', 'None', 'Allow'))
    }
    if ($dir.Exists) {
        Set-Acl -LiteralPath $DataDir -AclObject $acl
    } elseif ($PSVersionTable.PSEdition -eq 'Desktop') {
        $dir.Create($acl)
    } else {
        [IO.FileSystemAclExtensions]::Create($dir, $acl)
    }
}

$remoteKeys = 'MVNXCRON_REMOTE_FILE','MVNXCRON_REMOTE_PROVIDER','MVNXCRON_REMOTE_URL',
    'MVNXCRON_REMOTE_TOKEN','MVNXCRON_REMOTE_DATABASE','MVNXCRON_REMOTE_NAMESPACE'
function Clear-RemoteOptions {
    foreach ($key in $remoteKeys) { Remove-Item "Env:$key" -ErrorAction SilentlyContinue }
}
function Invoke-CLI([string[]]$Options) {
    & $exe --data-dir $DataDir @Options
    if ($LASTEXITCODE -ne 0) { throw "mvnxcron failed (exit $LASTEXITCODE)." }
}
function Get-Option([string]$Key, [string]$Default) {
    $value = [Environment]::GetEnvironmentVariable($Key, 'Process')
    if ($value) { return $value }
    return $Default
}
function Test-TrueOption([string]$Key) {
    $value = [Environment]::GetEnvironmentVariable($Key, 'Process')
    return $value -and $value -match '^(?i:true|yes|1)$'
}
function Assert-TaskLiteral([string]$Value) {
    if ($Value -match '%[^%]*%' -or $Value -match '\$\(Arg\d') {
        throw 'Task Scheduler expands %variables% and $(ArgN); use literal paths and arguments without these patterns.'
    }
}
function ConvertTo-TaskArgument([string]$Value) {
    $builder = [Text.StringBuilder]::new()
    $slashes = 0
    foreach ($ch in $Value.ToCharArray()) {
        if ($ch -eq '"') {
            [void]$builder.Append([char]'\', $slashes + 1)
        }
        [void]$builder.Append($ch)
        if ($ch -eq '\') { $slashes++ } else { $slashes = 0 }
    }
    if ($slashes -gt 0) { [void]$builder.Append([char]'\', $slashes) }
    return '"' + $builder.ToString() + '"'
}
function Remove-StateTree([string]$Target) {
    # Delete reparse points themselves, never their targets.
    $dir = [IO.DirectoryInfo]::new($Target)
    foreach ($entry in $dir.GetFileSystemInfos()) {
        if (($entry.Attributes -band [IO.FileAttributes]::ReparsePoint) -ne 0) {
            if ($entry -is [IO.DirectoryInfo]) { [IO.Directory]::Delete($entry.FullName, $false) }
            else { [IO.File]::Delete($entry.FullName) }
        } elseif ($entry -is [IO.DirectoryInfo]) {
            if (($entry.Attributes -band [IO.FileAttributes]::ReadOnly) -ne 0) {
                $entry.Attributes = [IO.FileAttributes]::Normal
            }
            Remove-StateTree $entry.FullName
        } else {
            if (($entry.Attributes -band [IO.FileAttributes]::ReadOnly) -ne 0) {
                $entry.Attributes = [IO.FileAttributes]::Normal
            }
            [IO.File]::Delete($entry.FullName)
        }
    }
    [IO.Directory]::Delete($Target, $false)
}
function Stop-RegisteredTask {
    if (!$task -or $task.State -notin 2,4) { return }
    $task.Stop(0)
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        $current = $folder.GetTask($name)
        if ($current.State -in 1,3) { return }
        Start-Sleep -Milliseconds 100
    } while ($timer.Elapsed.TotalSeconds -lt 10)
    throw "Task $name did not stop."
}

# Do not leave credentials or offline overrides changed in the caller's session.
$saved = @{}
foreach ($key in ($remoteKeys + 'MVNXCRON_NO_REMOTE_SYNC' + 'MVNXCRON_CONTROL_PORT')) {
    $saved[$key] = [Environment]::GetEnvironmentVariable($key, 'Process')
}
try {
    if ($Action -eq 'uninstall' -and $Root) {
        Clear-RemoteOptions
        Stop-RegisteredTask
        if ($task) { $folder.DeleteTask($name, 0) }
        if ($Purge) {
            $leaf = Split-Path -Leaf $DataDir
            $dir = Get-Item -LiteralPath $DataDir -Force
            if ($leaf -notin @('mvnxcron','mvnxcron-root') -or
                ($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                !(Test-Path -LiteralPath "$DataDir\daemon.lock" -PathType Leaf)) {
                throw "Refusing to purge unrecognized state: $DataDir"
            }
            $lock = $null
            try {
                $lock = [IO.File]::Open("$DataDir\daemon.lock", [IO.FileMode]::Open,
                    [IO.FileAccess]::ReadWrite, [IO.FileShare]::None)
            } catch {
                throw "Refusing to purge an active daemon's state: $DataDir"
            } finally {
                if ($lock) { $lock.Dispose() }
            }
            Remove-StateTree $DataDir
        } else {
            Write-Output "Kept data: $DataDir"
        }
        if ($task) { Write-Output "Removed root-run mvnxcron task: $name" }
        else { Write-Output 'mvnxcron root task not installed.' }
        return
    }
    if ($Action -eq 'uninstall') {
        Clear-RemoteOptions
        $options = @('uninstall','--yes')
        if ($System) { $options += '--system' }
        if ($Purge) {
            $dir = Get-Item -LiteralPath $DataDir -Force
            if (($dir.Attributes -band [IO.FileAttributes]::ReparsePoint) -or
                !(Test-Path -LiteralPath "$DataDir\daemon.lock" -PathType Leaf)) {
                throw "Refusing to purge unrecognized state: $DataDir"
            }
            $options += '--purge'
        }
        Invoke-CLI $options
        return
    }
    Initialize-State
    if ($RemoteFile) {
        Clear-RemoteOptions
        Invoke-CLI @('--no-log','remote','set','--file',(Get-Item -LiteralPath $RemoteFile).FullName)
    } elseif ($env:MVNXCRON_REMOTE_PROVIDER -or $env:MVNXCRON_REMOTE_URL -or
              !(Test-Path -LiteralPath "$DataDir\remote.secret.json" -PathType Leaf)) {
        if (!$env:MVNXCRON_REMOTE_PROVIDER) { $env:MVNXCRON_REMOTE_PROVIDER = 'sqlite' }
        if ($env:MVNXCRON_REMOTE_PROVIDER -in 'none','skip') {
            $env:MVNXCRON_NO_REMOTE_SYNC = 'true'
        } else {
            if ($env:MVNXCRON_REMOTE_PROVIDER -eq 'sqlite' -and !$env:MVNXCRON_REMOTE_URL) {
                $env:MVNXCRON_REMOTE_URL = "sqlite://$DataDir\mvnxcron-remote.sqlite3"
            }
            Invoke-CLI @('--no-log','remote','set')
        }
    }
    Clear-RemoteOptions
    if ($Root) {
        $serviceArgs = [Collections.Generic.List[string]]::new()
        $serviceArgs.Add('--data-dir'); $serviceArgs.Add($DataDir)
        $serviceArgs.Add('--local-db'); $serviceArgs.Add((Get-Option 'MVNXCRON_LOCAL_DB' (Join-Path $DataDir 'cache.sqlite3')))
        if (Test-TrueOption 'MVNXCRON_NO_LOG') {
            $serviceArgs.Add('--no-log')
        } else {
            $serviceArgs.Add('--log-level'); $serviceArgs.Add((Get-Option 'MVNXCRON_LOG_LEVEL' 'info'))
            $serviceArgs.Add('--log-format'); $serviceArgs.Add((Get-Option 'MVNXCRON_LOG_FORMAT' 'compact'))
            $serviceArgs.Add('--log-file'); $serviceArgs.Add((Get-Option 'MVNXCRON_LOG_FILE' (Join-Path $DataDir 'daemon.log')))
            if (Test-TrueOption 'MVNXCRON_NO_COLOR') { $serviceArgs.Add('--no-color') }
        }
        $serviceArgs.AddRange([string[]]@(
            'run',
            '--bind', (Get-Option 'MVNXCRON_BIND' '127.0.0.1'),
            '--port', (Get-Option 'MVNXCRON_PORT' '57321'),
            '--remote-check-secs', (Get-Option 'MVNXCRON_REMOTE_CHECK_SECS' '300'),
            '--initial-sync-delay-secs', (Get-Option 'MVNXCRON_INITIAL_SYNC_DELAY_SECS' '30'),
            '--max-parallel', (Get-Option 'MVNXCRON_MAX_PARALLEL' '4')))
        if (Test-TrueOption 'MVNXCRON_NO_REMOTE_SYNC') { $serviceArgs.Add('--no-remote-sync') }
        $argumentLine = ($serviceArgs | ForEach-Object { ConvertTo-TaskArgument $_ }) -join ' '
        Assert-TaskLiteral $exe
        Assert-TaskLiteral $argumentLine
        $newDefinition = $scheduler.NewTask(0)
        $trigger = $newDefinition.Triggers.Create(8) # TASK_TRIGGER_BOOT
        $newDefinition.Principal.RunLevel = 1 # TASK_RUNLEVEL_HIGHEST
        $newSettings = $newDefinition.Settings
        $newSettings.ExecutionTimeLimit = 'PT0S'
        $newSettings.DisallowStartIfOnBatteries = $false
        $newSettings.StopIfGoingOnBatteries = $false
        $newSettings.MultipleInstances = 2 # TASK_INSTANCES_IGNORE_NEW
        $taskAction = $newDefinition.Actions.Create(0) # TASK_ACTION_EXEC
        $taskAction.Path = $exe
        $taskAction.Arguments = $argumentLine
        $taskAction.WorkingDirectory = $DataDir
        $task = $folder.RegisterTaskDefinition($name, $newDefinition, 6, 'NT AUTHORITY\SYSTEM', $null, 5, $null)
        Stop-RegisteredTask
        [void]$task.Run($null)
        $timer = [Diagnostics.Stopwatch]::StartNew()
        do {
            $current = $folder.GetTask($name)
            if ($current.State -eq 4) { break }
            Start-Sleep -Milliseconds 100
        } while ($timer.Elapsed.TotalSeconds -lt 10)
        if ($current.State -ne 4) { throw "Task $name did not start." }
    } else {
        $options = @('service','install')
        if ($System) { $options += '--system','--service-user',$ServiceUser }
        Invoke-CLI $options
    }
    Remove-Item Env:MVNXCRON_CONTROL_PORT -ErrorAction SilentlyContinue
    for ($i = 0; $i -lt 50; $i++) {
        # Windows PowerShell 5.1 can turn redirected native stderr into a
        # terminating error while the daemon is still opening the listener.
        $ErrorActionPreference = 'Continue'
        & $exe --data-dir $DataDir --no-log --control-timeout-secs 1 status *> $null
        $ErrorActionPreference = 'Stop'
        if ($LASTEXITCODE -eq 0) {
            $port = Get-Content -LiteralPath "$DataDir\port" -TotalCount 1
            $bind = if ($env:MVNXCRON_BIND) { $env:MVNXCRON_BIND } else { '127.0.0.1' }
            Write-Output "Data: $DataDir`nCMS: http://${bind}:$port"
            return
        }
        Start-Sleep -Milliseconds 200
    }
    if ($Root) { try { Stop-RegisteredTask } catch {} }
    throw "The CMS did not respond. Check task $name and the daemon log."
} finally {
    foreach ($key in $saved.Keys) {
        if ($null -eq $saved[$key]) { Remove-Item "Env:$key" -ErrorAction SilentlyContinue }
        else { [Environment]::SetEnvironmentVariable($key, $saved[$key], 'Process') }
    }
}
