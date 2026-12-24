[CmdletBinding()]
param([string]$ServiceUser, [string]$DataDir, [string]$RemoteFile, [switch]$Help)
& "$PSScriptRoot\xcron-windows.ps1" -Action install -System @PSBoundParameters
