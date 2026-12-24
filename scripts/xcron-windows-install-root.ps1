[CmdletBinding()]
param([string]$DataDir, [string]$RemoteFile, [switch]$Help)
& "$PSScriptRoot\xcron-windows.ps1" -Action install -Root @PSBoundParameters
