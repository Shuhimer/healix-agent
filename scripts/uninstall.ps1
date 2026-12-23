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

# The service has its own directory, unless it was given another one.
$machine = Join-Path $env:ProgramData 'healix'
$profileDir = [IO.Path]::GetFullPath($env:USERPROFILE).TrimEnd('\')
$data = if ($env:HEALIX_HOME) { @($env:HEALIX_HOME) }
elseif ($System) { @($machine) }
else { @((Join-Path $profileDir '.healix'), (Join-Path $env:APPDATA 'healix'), (Join-Path $env:LOCALAPPDATA 'healix')) }
foreach ($d in $data) {
    if (-not (Test-Path -LiteralPath $d -PathType Container)) { continue }
    if (-not $Purge) { Write-Output "kept $d"; continue }
    # What a link leads to is what counts, and is deleted together with it.
    $links = @()
    $at = [IO.Path]::GetFullPath((Resolve-Path -LiteralPath $d).ProviderPath).TrimEnd('\')
    for ($i = 0; $i -lt 10; $i++) {
        $item = Get-Item -LiteralPath $at -Force
        if (-not ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) -or -not $item.LinkType) { break }
        $links += $at
        $to = [string](@($item.Target)[0]) -replace '^\\\\\?\\|^\\\?\?\\', ''
        if (-not [IO.Path]::IsPathRooted($to)) { $to = Join-Path (Split-Path -Parent $at) $to }
        $at = [IO.Path]::GetFullPath($to).TrimEnd('\')
    }
    # Neither a drive, nor the profile or anything around it.
    if ($at -match '^([A-Za-z]:)?$' -or "$profileDir\".StartsWith("$at\", [StringComparison]::OrdinalIgnoreCase)) {
        Write-Warning "not deleted, because it is no directory of its own: $d"
        continue
    }
    # Only directories that are recognisably ours.
    $known = 'config.toml', 'config\config.toml', 'data\healix.db' | Where-Object { Test-Path -LiteralPath (Join-Path $at $_) }
    $settings = 'settings.json', 'config\settings.json' | ForEach-Object { Join-Path $at $_ } | Where-Object { Test-Path -LiteralPath $_ }
    if ($settings | Where-Object { Select-String -Quiet -SimpleMatch '"healix"' -LiteralPath $_ }) { $known = $true }
    if ($known -or (Split-Path -Leaf $at) -eq 'healix' -or $at -eq (Join-Path $profileDir '.healix')) {
        Remove-Item -LiteralPath $at -Recurse -Force
        # Only the link itself; Remove-Item would ask about its content.
        foreach ($l in $links) { [IO.Directory]::Delete($l) }
        Write-Output "deleted $d"
    } else {
        Write-Warning "not deleted, because it does not look like a healix directory: $d"
    }
}
if (-not $System -and -not $env:HEALIX_HOME -and (Test-Path -LiteralPath $machine)) {
    Write-Output "kept $machine, which belongs to the service; -System -Purge deletes it"
}
exit 0
