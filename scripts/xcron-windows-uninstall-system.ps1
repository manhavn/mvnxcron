[CmdletBinding()]
param([string]$ServiceUser, [string]$DataDir, [switch]$Purge, [switch]$Help)
& "$PSScriptRoot\xcron-windows.ps1" -Action uninstall -System @PSBoundParameters
