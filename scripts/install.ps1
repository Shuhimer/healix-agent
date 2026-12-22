<#
.SYNOPSIS
Installs or upgrades healix from the unpacked release archive this script is in.
Works offline. Configuration and data are never touched.
.PARAMETER System
For everybody, in Program Files. Needs an elevated prompt.
.PARAMETER Prefix
Another directory.
.PARAMETER Service
Also register the Windows service. Needs an elevated prompt.
.PARAMETER NoPath
Leave PATH alone.
.PARAMETER Rollback
Go back to the version before the last upgrade.
#>
[CmdletBinding()]
param([switch]$System, [string]$Prefix, [switch]$Service, [switch]$NoPath, [switch]$Rollback)
$ErrorActionPreference = 'Stop'

if (-not $Prefix) {
    $Prefix = if ($System) { Join-Path $env:ProgramFiles 'healix' } else { Join-Path $env:LOCALAPPDATA 'Programs\healix' }
}
$exe = Join-Path $Prefix 'healix.exe'
$kept = Join-Path $Prefix 'healix.previous.exe'
$new = Join-Path $PSScriptRoot 'healix.exe'
$script:restart = $null

function Test-Daemon {
    if (-not (Test-Path -LiteralPath $exe)) { return $false }
    & $exe daemon status *> $null
    return $LASTEXITCODE -eq 0
}
# A running program cannot be replaced. Its work ends in a resumable state and
# goes on with the new version.
function Stop-Healix {
    $s = Get-Service -Name healix -ErrorAction SilentlyContinue
    if ($s -and $s.Status -eq 'Running') {
        Stop-Service -Name healix
        $script:restart = 'service'
    } elseif (Test-Daemon) {
        & $exe daemon stop | Out-Null
        $script:restart = 'daemon'
    }
}
function Start-Healix {
    if ($script:restart -eq 'service') { Start-Service -Name healix }
    elseif ($script:restart -eq 'daemon') { & $exe daemon start | Out-Host }
}
# The process may need a moment to let go of its file.
function Move-Stubborn($from, $to) {
    for ($i = 0; ; $i++) {
        try { Move-Item -LiteralPath $from -Destination $to -Force; return }
        catch { if ($i -ge 50) { throw }; Start-Sleep -Milliseconds 200 }
    }
}

if ($Rollback) {
    if (-not (Test-Path -LiteralPath $kept)) { throw "there is no previous version in $Prefix" }
    Stop-Healix
    Move-Stubborn $exe "$kept.new"
    Move-Stubborn $kept $exe
    Move-Stubborn "$kept.new" $kept
    Start-Healix
    Write-Output "back to $((& $exe version) | Select-Object -First 1)"
    exit 0
}

if (-not (Test-Path -LiteralPath $new)) { throw 'healix.exe is not next to this script; unpack the whole archive' }
& $new version *> $null
if ($LASTEXITCODE -ne 0) { throw 'this build does not run on this computer' }

New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
Copy-Item -LiteralPath $new -Destination (Join-Path $Prefix 'healix.new.exe') -Force
Stop-Healix
if (Test-Path -LiteralPath $exe) { Move-Stubborn $exe $kept }
Move-Stubborn (Join-Path $Prefix 'healix.new.exe') $exe
Start-Healix
Write-Output "installed $((& $exe version) | Select-Object -First 1) in $Prefix"

if (-not $NoPath) {
    $scope = if ($System) { 'Machine' } else { 'User' }
    $path = [Environment]::GetEnvironmentVariable('Path', $scope)
    if (($path -split ';') -notcontains $Prefix) {
        [Environment]::SetEnvironmentVariable('Path', (@($path, $Prefix) | Where-Object { $_ }) -join ';', $scope)
        Write-Output 'added to PATH; open a new terminal to use it'
    }
}
if ($Service) {
    & $exe service install
    if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
}
Write-Output 'next: healix init'
exit 0
