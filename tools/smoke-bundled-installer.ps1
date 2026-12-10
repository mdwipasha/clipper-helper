<#
.SYNOPSIS
Smoke-tests a bundled Klypwise NSIS installer on Windows:
checks size budget, runs silent install (/S /D=...), verifies all bundled
resources + licenses/, measures install footprint, and verifies clean silent uninstall (/S).
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $true)]
  [string]$SetupExe,

  [Parameter(Mandatory = $false)]
  [int]$MaxInstallerMb = 320,

  [Parameter(Mandatory = $false)]
  [switch]$ExpectBaseModel,

  [Parameter(Mandatory = $false)]
  [string]$TempDir = $env:TEMP,

  [Parameter(Mandatory = $false)]
  [string]$MetricsOutJson
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $SetupExe)) {
  throw "NSIS setup executable not found: $SetupExe"
}

$setupItem = Get-Item -LiteralPath $SetupExe
$installerBytes = [int64]$setupItem.Length
$installerMiB = [Math]::Round($installerBytes / 1MB, 2)
$maxBytes = [int64]$MaxInstallerMb * 1MB

$sha256 = (Get-FileHash -LiteralPath $SetupExe -Algorithm SHA256).Hash.ToLowerInvariant()

Write-Host "Bundled installer : $($setupItem.Name)"
Write-Host ("Installer size    : {0} bytes ({1:N2} MiB / budget {2} MiB)" -f $installerBytes, $installerMiB, $MaxInstallerMb)
Write-Host "Installer SHA-256 : $sha256"

if ($installerBytes -gt $maxBytes) {
  throw ("Installer size {0:N2} MiB exceeds configured budget of {1} MiB!" -f $installerMiB, $MaxInstallerMb)
}

if ([string]::IsNullOrWhiteSpace($TempDir)) {
  $TempDir = [System.IO.Path]::GetTempPath()
}
$smokeId = [Guid]::NewGuid().ToString('N').Substring(0, 8)
$installDir = Join-Path $TempDir "klypwise-nsis-smoke-$smokeId"
if (Test-Path -LiteralPath $installDir) {
  Remove-Item -Recurse -Force -LiteralPath $installDir
}

$installProc = Start-Process -FilePath $setupItem.FullName -ArgumentList '/S', "/D=$installDir" -Wait -PassThru
if ($installProc.ExitCode -ne 0) {
  throw "Silent NSIS install exited with code $($installProc.ExitCode)"
}

$requiredFiles = @(
  'klypwise-desktop.exe',
  'uninstall.exe',
  'resources\models\ggml-small-q5_1.bin',
  'resources\components\yt-dlp\2026.10.26\yt-dlp.exe',
  'resources\components\qjs\v0.18.0\qjs.exe',
  'resources\components\ffmpeg\n9.0.2-58-g8c7ef49002-20261119\ffmpeg.exe',
  'resources\components\ffmpeg\n9.0.2-58-g8c7ef49002-20261119\ffprobe.exe',
  'resources\components\whisper-cli\1.9.5\whisper-cli.exe',
  'licenses\THIRD_PARTY_NOTICES.md',
  'licenses\ffmpeg\COPYING.LGPLv3',
  'licenses\ffmpeg\LICENSE.txt',
  'licenses\ffmpeg\BUILDCONF.txt',
  'licenses\ffmpeg\SOURCE_OFFER.txt',
  'licenses\fonts\Anton-OFL.txt'
)
if ($ExpectBaseModel) {
  $requiredFiles += 'resources\models\ggml-base.bin'
}

foreach ($rel in $requiredFiles) {
  $abs = Join-Path $installDir $rel
  if (-not (Test-Path -LiteralPath $abs -PathType Leaf)) {
    throw "Missing expected bundled file after install: $rel"
  }
}

$footprintBytes = [int64](Get-ChildItem -LiteralPath $installDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
$footprintMiB = [Math]::Round($footprintBytes / 1MB, 2)
Write-Host ("Install footprint : {0} bytes ({1:N2} MiB)" -f $footprintBytes, $footprintMiB)

$uninstExe = Join-Path $installDir 'uninstall.exe'
$uninstProc = Start-Process -FilePath $uninstExe -ArgumentList '/S' -Wait -PassThru
Start-Sleep -Seconds 2
if ($uninstProc.ExitCode -ne 0) {
  throw "Silent NSIS uninstall exited with code $($uninstProc.ExitCode)"
}

if (Test-Path -LiteralPath $installDir) {
  $leftovers = @(Get-ChildItem -LiteralPath $installDir -Recurse -ErrorAction SilentlyContinue)
  if ($leftovers.Count -gt 0) {
    $names = ($leftovers | ForEach-Object { $_.FullName }) -join '; '
    throw "Silent uninstall left files behind in ${installDir}: $names"
  }
  Remove-Item -Recurse -Force -LiteralPath $installDir -ErrorAction SilentlyContinue
}
Write-Host "Clean uninstall verified: install directory removed ($installDir)."

$metrics = @{
  installerName = $setupItem.Name
  installerBytes = $installerBytes
  installerMiB = $installerMiB
  footprintBytes = $footprintBytes
  footprintMiB = $footprintMiB
  sha256 = $sha256
  maxBudgetMiB = $MaxInstallerMb
  expectBaseModel = [bool]$ExpectBaseModel
}

if (-not [string]::IsNullOrWhiteSpace($MetricsOutJson)) {
  $parent = Split-Path -Parent $MetricsOutJson
  if (-not [string]::IsNullOrWhiteSpace($parent) -and -not (Test-Path -LiteralPath $parent)) {
    New-Item -ItemType Directory -Path $parent | Out-Null
  }
  $metrics | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $MetricsOutJson -Encoding UTF8
}

if ($env:GITHUB_ENV) {
  "INSTALLER_NAME=$($setupItem.Name)" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
  "INSTALLER_SIZE_BYTES=$installerBytes" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
  "INSTALLER_SIZE_MIB=$installerMiB" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
  "INSTALL_FOOTPRINT_BYTES=$footprintBytes" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
  "INSTALL_FOOTPRINT_MIB=$footprintMiB" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
  "INSTALLER_SHA256=$sha256" | Out-File -FilePath $env:GITHUB_ENV -Append -Encoding UTF8
}
