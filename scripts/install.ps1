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
$script:registered = $false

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
        $script:restart = 'service'
        Stop-Service -Name healix
    } elseif (Test-Daemon) {
        $script:restart = 'daemon'
        & $exe daemon stop | Out-Null
    }
}
function Start-Healix {
    $how = $script:restart
    $script:restart = $null
    # The new service may have the same directory, and need a moment.
    if ($script:registered -and $how -eq 'daemon') {
        for ($i = 0; $i -lt 5 -and -not (Test-Daemon); $i++) { Start-Sleep -Seconds 1 }
    }
    if ($how -eq 'service') { Start-Service -Name healix }
    elseif ($how -eq 'daemon' -and -not (Test-Daemon)) {
        & $exe daemon start | Out-Host
        if ($LASTEXITCODE -ne 0) { throw 'the daemon does not start again' }
    }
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
    # However this ends, there is a program, and what ran before runs again.
    try {
        Stop-Healix
        Move-Stubborn $exe "$kept.new"
        Move-Stubborn $kept $exe
        Move-Stubborn "$kept.new" $kept
    } finally {
        if (-not (Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath "$kept.new")) { Move-Stubborn "$kept.new" $exe }
        Start-Healix
    }
    Write-Output "back to $((& $exe version) | Select-Object -First 1)"
    exit 0
}

if (-not (Test-Path -LiteralPath $new)) { throw 'healix.exe is not next to this script; unpack the whole archive' }
& $new version *> $null
if ($LASTEXITCODE -ne 0) { throw 'this build does not run on this computer' }

New-Item -ItemType Directory -Force -Path $Prefix | Out-Null
Copy-Item -LiteralPath $new -Destination (Join-Path $Prefix 'healix.new.exe') -Force
$code = 0
# However this ends, there is a program, and what ran before runs again.
try {
    Stop-Healix
    if (Test-Path -LiteralPath $exe) { Move-Stubborn $exe $kept }
    Move-Stubborn (Join-Path $Prefix 'healix.new.exe') $exe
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
        # Starts it as well, and there can only be one daemon in a directory.
        & $exe service install | Out-Host
        $code = $LASTEXITCODE
        if ($code -eq 0) {
            $script:registered = $true
            if ($script:restart -eq 'service') { $script:restart = $null }
        }
    }
} finally {
    if (-not (Test-Path -LiteralPath $exe) -and (Test-Path -LiteralPath $kept)) { Copy-Item -LiteralPath $kept -Destination $exe }
    Start-Healix
}
if ($code -ne 0) { exit $code }
Write-Output 'next: healix init'
exit 0
