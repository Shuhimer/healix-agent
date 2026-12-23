<#
.SYNOPSIS
Removes healix. Configuration and data stay unless -Purge is given.
#>
[CmdletBinding()]
param([switch]$System, [string]$Prefix, [switch]$NoPath, [switch]$Purge)
$ErrorActionPreference = 'Stop'

if (-not $Prefix) {
    $Prefix = if ($System) { Join-Path $env:ProgramFiles 'healix' } else { Join-Path $env:LOCALAPPDATA 'Programs\healix' }
}
$exe = Join-Path $Prefix 'healix.exe'
if (Test-Path -LiteralPath $exe) {
    if (Get-Service -Name healix -ErrorAction SilentlyContinue) {
        & $exe service uninstall
        if ($LASTEXITCODE -ne 0) { throw 'the service could not be removed; use an elevated prompt' }
    }
    & $exe daemon status *> $null
    if ($LASTEXITCODE -eq 0) { & $exe daemon stop | Out-Null }
    foreach ($f in 'healix.exe', 'healix.previous.exe', 'healix.new.exe') {
        $p = Join-Path $Prefix $f
        for ($i = 0; Test-Path -LiteralPath $p; $i++) {
            try { Remove-Item -LiteralPath $p -Force }
            catch { if ($i -ge 50) { throw }; Start-Sleep -Milliseconds 200 }
        }
    }
    if (-not (Get-ChildItem -LiteralPath $Prefix -Force)) { Remove-Item -LiteralPath $Prefix }
}
if (-not $NoPath) {
    $scope = if ($System) { 'Machine' } else { 'User' }
    $path = [Environment]::GetEnvironmentVariable('Path', $scope)
    $left = ($path -split ';' | Where-Object { $_ -and $_ -ne $Prefix }) -join ';'
    if ($left -ne $path) { [Environment]::SetEnvironmentVariable('Path', $left, $scope) }
}
Write-Output "removed healix from $Prefix"

$data = if ($env:HEALIX_HOME) { @($env:HEALIX_HOME) } else { @((Join-Path $env:USERPROFILE '.healix'), (Join-Path $env:APPDATA 'healix'), (Join-Path $env:LOCALAPPDATA 'healix')) }
foreach ($d in $data) {
    if (-not (Test-Path -LiteralPath $d)) { continue }
    $at = (Resolve-Path -LiteralPath $d).ProviderPath.TrimEnd('\')
    if ($at -match '^([A-Za-z]:)?$' -or $at -eq $env:USERPROFILE.TrimEnd('\')) {
        Write-Warning "not deleted, because it is no directory of its own: $d"
        continue
    }
    if (-not $Purge) { Write-Output "kept $d"; continue }
    # Only directories that are recognisably ours.
    $known = 'config.toml', 'config\config.toml', 'data\healix.db' | Where-Object { Test-Path -LiteralPath (Join-Path $d $_) }
    $settings = 'settings.json', 'config\settings.json' | ForEach-Object { Join-Path $d $_ } | Where-Object { Test-Path -LiteralPath $_ }
    if ($settings | Where-Object { Select-String -Quiet -SimpleMatch '"healix"' -LiteralPath $_ }) { $known = $true }
    if ($known -or (Split-Path -Leaf $d) -eq 'healix' -or $d -eq (Join-Path $env:USERPROFILE '.healix')) {
        Remove-Item -LiteralPath $d -Recurse -Force
        Write-Output "deleted $d"
    } else {
        Write-Warning "not deleted, because it does not look like a healix directory: $d"
    }
}
exit 0
