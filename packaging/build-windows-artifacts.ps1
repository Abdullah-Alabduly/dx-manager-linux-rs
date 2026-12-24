param(
    [string]$VersionTag = "v4.0.0"
)

$ErrorActionPreference = "Stop"

$VersionClean = $VersionTag.TrimStart("v")
$RootDir = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
$DistDir = Join-Path $RootDir "dist"
$RuntimeDir = Join-Path $RootDir "staging\runtime"
$StageDir = Join-Path $DistDir "win-stage"

if (-not (Test-Path (Join-Path $RuntimeDir "scrcpy.exe"))) {
    & (Join-Path $RootDir "scripts\bundle-scrcpy.ps1") -OutDir $RuntimeDir
}

$Bin = Join-Path $RootDir "target\release\dx-manager.exe"
if (-not (Test-Path $Bin)) {
    throw "Release binary missing at $Bin — run cargo build --release first"
}

if (Test-Path $DistDir) { Remove-Item -Path $DistDir -Recurse -Force }
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "runtime") | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $StageDir "licenses") | Out-Null

Copy-Item -Path $Bin -Destination (Join-Path $StageDir "dx-manager.exe") -Force
Copy-Item -Path (Join-Path $RuntimeDir "*") -Destination (Join-Path $StageDir "runtime") -Recurse -Force
Copy-Item -Path (Join-Path $RootDir "LICENSE") -Destination $StageDir -Force
Copy-Item -Path (Join-Path $RootDir "NOTICE.md") -Destination $StageDir -Force
Copy-Item -Path (Join-Path $RootDir "README.md") -Destination $StageDir -Force
Copy-Item -Path (Join-Path $RootDir "licenses\*") -Destination (Join-Path $StageDir "licenses") -Force

# 1. Portable Windows .zip
$ZipOut = Join-Path $DistDir "dx-manager-windows-$VersionClean-x86_64.zip"
Compress-Archive -Path (Join-Path $StageDir "*") -DestinationPath $ZipOut -Force
Write-Host "Built portable Windows archive: $ZipOut"

# 2. Windows Installer (.exe via NSIS)
$ExeOut = Join-Path $DistDir "dx-manager-windows-$VersionClean-x86_64-setup.exe"
$Makensis = (Get-Command makensis -ErrorAction SilentlyContinue).Source
if (-not $Makensis) {
    $DefaultNsis = "C:\Program Files (x86)\NSIS\makensis.exe"
    if (Test-Path $DefaultNsis) { $Makensis = $DefaultNsis }
}
if (-not $Makensis) {
    throw "NSIS makensis.exe not found on PATH"
}

$NsiScript = Join-Path $RootDir "packaging\windows\installer.nsi"
& $Makensis "/DAPP_VERSION=$VersionClean" "/DSTAGE_DIR=$StageDir" "/DOUT_FILE=$ExeOut" $NsiScript
if ($LASTEXITCODE -ne 0) {
    throw "makensis failed with exit code $LASTEXITCODE"
}
Write-Host "Built Windows installer: $ExeOut"

Remove-Item -Path $StageDir -Recurse -Force
Get-ChildItem $DistDir | Format-Table Name, Length -AutoSize
