<#
.SYNOPSIS
Verifies the SHA-256 checksum of the ClipperHelper Windows installer against SHA256SUMS.txt.

.DESCRIPTION
Place this script in the same folder as SHA256SUMS.txt and the ClipperHelper NSIS installer (.exe),
or pass explicit -InstallerPath / -ChecksumFile parameters.

Compatible with Windows PowerShell 5.1 and PowerShell 7+.
#>
[CmdletBinding()]
param(
  [Parameter(Mandatory = $false)]
  [string]$InstallerPath,

  [Parameter(Mandatory = $false)]
  [string]$ChecksumFile
)

$ErrorActionPreference = 'Stop'

$baseDir = Split-Path -Parent $MyInvocation.MyCommand.Path
if ([string]::IsNullOrWhiteSpace($baseDir)) {
  $baseDir = (Get-Location).Path
}

if ([string]::IsNullOrWhiteSpace($ChecksumFile)) {
  $ChecksumFile = Join-Path $baseDir 'SHA256SUMS.txt'
}

if (-not (Test-Path -LiteralPath $ChecksumFile)) {
  Write-Host "[GAGAL] File checksum tidak ditemukan: $ChecksumFile" -ForegroundColor Red
  exit 1
}

if ([string]::IsNullOrWhiteSpace($InstallerPath)) {
  $candidates = Get-ChildItem -LiteralPath $baseDir -Filter 'ClipperHelper*_x64-setup.exe' -File |
    Sort-Object Name -Descending
  if ($candidates.Count -eq 0) {
    $candidates = Get-ChildItem -LiteralPath $baseDir -Filter '*.exe' -File |
      Sort-Object Name -Descending
  }
  if ($candidates.Count -eq 0) {
    Write-Host "[GAGAL] Installer .exe tidak ditemukan di: $baseDir" -ForegroundColor Red
    exit 1
  }
  $InstallerPath = $candidates[0].FullName
}

if (-not (Test-Path -LiteralPath $InstallerPath)) {
  Write-Host "[GAGAL] File installer tidak ditemukan: $InstallerPath" -ForegroundColor Red
  exit 1
}

$installerName = [System.IO.Path]::GetFileName($InstallerPath)
$lines = Get-Content -LiteralPath $ChecksumFile -Encoding UTF8 | Where-Object {
  -not [string]::IsNullOrWhiteSpace($_) -and -not $_.TrimStart().StartsWith('#')
}

$expectedHash = $null
foreach ($line in $lines) {
  if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') {
    $hashCandidate = $Matches[1].ToLowerInvariant()
    $fileCandidate = [System.IO.Path]::GetFileName($Matches[2].Trim())
    if ($fileCandidate -eq $installerName) {
      $expectedHash = $hashCandidate
      break
    }
  }
}

if ([string]::IsNullOrWhiteSpace($expectedHash)) {
  Write-Host "[GAGAL] Entri untuk '$installerName' tidak ditemukan di $ChecksumFile" -ForegroundColor Red
  exit 1
}

Write-Host "Memeriksa SHA-256 untuk: $installerName"
$sha256 = [System.Security.Cryptography.SHA256]::Create()
$stream = [System.IO.File]::OpenRead($InstallerPath)
try {
  $hashBytes = $sha256.ComputeHash($stream)
}
finally {
  $stream.Dispose()
  $sha256.Dispose()
}
$actualHash = ([System.BitConverter]::ToString($hashBytes) -replace '-', '').ToLowerInvariant()

Write-Host "  Expected : $expectedHash"
Write-Host "  Actual   : $actualHash"

if ($actualHash -eq $expectedHash) {
  Write-Host ""
  Write-Host "[OK] Checksum SHA-256 COCOK. File installer utuh dan belum dimodifikasi." -ForegroundColor Green
  Write-Host "Catatan Beta 0: Installer ini belum ditandatangani (unsigned)."
  Write-Host "Jika muncul jendela Windows SmartScreen ('Windows protected your PC'), klik 'More info' -> 'Run anyway'."
  exit 0
}
else {
  Write-Host ""
  Write-Host "[GAGAL] Checksum SHA-256 TIDAK COCOK! Jangan jalankan installer ini; unduh ulang file." -ForegroundColor Red
  exit 1
}
