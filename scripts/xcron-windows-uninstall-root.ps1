[CmdletBinding()]
param([string]$DataDir, [switch]$Purge, [switch]$Help)
& "$PSScriptRoot\xcron-windows.ps1" -Action uninstall -Root @PSBoundParameters
