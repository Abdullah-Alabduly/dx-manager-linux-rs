# Reproducibly fetch and SHA-256 verify official open-source Genymobile scrcpy (Apache-2.0)
# for Windows x86_64, staging scrcpy.exe, scrcpy-server, adb.exe, DLLs, and LICENSE into staging/runtime/.
param(
    [string]$OutDir = ""
)

$ErrorActionPreference = "Stop"

$ScrcpyVersion = "v5.2"
$ArchiveName = "scrcpy-win64-$ScrcpyVersion.zip"
$DownloadUrl = "https://github.com/Genymobile/scrcpy/releases/download/$ScrcpyVersion/$ArchiveName"
$ExpectedSha256 = "f5f70ed1f7fa09577f1b6d79743623bfd52f325c5e4d3c37eec6771d8234e0fa"

$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $RootDir "staging\runtime"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$CacheFile = Join-Path $env:TEMP $ArchiveName

if (-not (Test-Path $CacheFile)) {
    Write-Host "Downloading official Genymobile scrcpy $ScrcpyVersion (Windows x86_64)..."
    Invoke-WebRequest -Uri $DownloadUrl -OutFile $CacheFile -UseBasicParsing
}

Write-Host "Verifying SHA-256 checksum for $ArchiveName..."
$ActualHash = (Get-FileHash -Path $CacheFile -Algorithm SHA256).Hash.ToLowerInvariant()
if ($ActualHash -ne $ExpectedSha256) {
    throw "SHA-256 mismatch for $ArchiveName! Expected $ExpectedSha256, got $ActualHash"
}

$TmpExtract = Join-Path $env:TEMP ("scrcpy-extract-" + [guid]::NewGuid().ToString("N"))
Expand-Archive -Path $CacheFile -DestinationPath $TmpExtract -Force
$SrcDir = Join-Path $TmpExtract "scrcpy-win64-$ScrcpyVersion"

Copy-Item -Path (Join-Path $SrcDir "*") -Destination $OutDir -Recurse -Force
Remove-Item -Path $TmpExtract -Recurse -Force

Write-Host "Staged verified scrcpy $ScrcpyVersion Windows runtime in ${OutDir}:"
& (Join-Path $OutDir "scrcpy.exe") --version | Select-Object -First 2
Get-ChildItem $OutDir | Format-Table Name, Length -AutoSize
