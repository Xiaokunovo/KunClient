# package-release.ps1 - KunClient Rust release packaging
#
# Why this script exists:
#   kun-server serves static files from console/ admin/ website/ assets/ next to the exe
#   (see kun-server/src/routes/static_assets.rs, fn root_dir). Hand-made zips used to
#   include only exe + DLLs + assets/, so a standalone deploy returned 404 for
#   /console/ and /admin/ - the console simply could not be opened.
#
# Usage:
#   powershell -File src\rust2\tools\package-release.ps1
#   powershell -File src\rust2\tools\package-release.ps1 -Version 1.0.1
#   powershell -File src\rust2\tools\package-release.ps1 -SkipBuild -NoZip
#
# Output: src\rust2\dist\KunClient-Rust-<version>-<date>.zip
[CmdletBinding()]
param(
    [string]$Version = '',
    [switch]$SkipBuild,
    [switch]$NoZip
)

$ErrorActionPreference = 'Stop'

$rust2      = Split-Path $PSScriptRoot -Parent
$repo       = Split-Path (Split-Path $rust2 -Parent) -Parent
$release    = Join-Path $rust2 'target\release'
$dist       = Join-Path $rust2 'dist'
$srcArchive = Join-Path $repo '_archive\server'

function Write-Step($m)  { Write-Host "  -> $m" -ForegroundColor Cyan }
function Write-Ok($m)    { Write-Host "  OK $m" -ForegroundColor Green }
function Write-Warn2($m) { Write-Host "  !! $m" -ForegroundColor Yellow }

if (-not $Version) {
    $cargo = Get-Content (Join-Path $rust2 'Cargo.toml') -Raw
    if ($cargo -match 'version\s*=\s*"([^"]+)"') { $Version = $Matches[1] }
    else { throw 'Cannot read workspace version from Cargo.toml; pass -Version' }
}
$stamp  = Get-Date -Format 'yyyyMMdd'
$name   = "KunClient-Rust-$Version-$stamp"
$stage  = Join-Path $dist $name
$binDir = Join-Path $stage 'bin'

Write-Host ''
Write-Host "KunClient Rust release packaging: $name" -ForegroundColor White

# -- 1. build (optional) -----------------------------------------------------
if (-not $SkipBuild) {
    Write-Step 'Building release binaries (kun-cli / kun-ui / kun-server / kun-website)...'
    $env:PATH = 'E:\msys64\mingw64\bin;' + "$env:USERPROFILE\.cargo\bin;" + $env:PATH
    Push-Location $rust2
    try {
        foreach ($p in @('kun-cli', 'kun-ui', 'kun-server', 'kun-website')) {
            & cargo build --release -p $p
            if ($LASTEXITCODE -ne 0) { throw "cargo build -p $p failed (exit $LASTEXITCODE)" }
        }
    } finally { Pop-Location }
    Write-Ok 'build finished'
} else {
    Write-Warn2 'skipping build (-SkipBuild), reusing target\release'
}

# -- 2. staging dir ----------------------------------------------------------
if (Test-Path $stage) { Remove-Item $stage -Recurse -Force }
New-Item -ItemType Directory -Path $binDir -Force | Out-Null

# -- 3. binaries -------------------------------------------------------------
Write-Step 'Collecting executables...'
$exes = @('kunclient-cli.exe', 'kun-ui.exe', 'kun-server.exe', 'kun-website.exe')
foreach ($src in $exes) {
    $from = Join-Path $release $src
    if (-not (Test-Path $from)) { throw "Missing $from - run cargo build --release first" }
    Copy-Item $from (Join-Path $binDir $src)
    Write-Ok $src
}

# -- 4. MinGW / Qt runtime DLLs ---------------------------------------------
# kun-ui links Qt6 + ICU; without these DLLs a double-click does nothing.
Write-Step 'Collecting MinGW / Qt runtime DLLs...'
$mingw = 'E:\msys64\mingw64\bin'
if (-not (Test-Path $mingw)) { throw "MSYS2 mingw64 not found: $mingw" }

function Get-PeImports([string]$path) {
    $bytes = [IO.File]::ReadAllBytes($path)
    if ($bytes.Length -lt 0x40) { return @() }
    $peOff = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOff + 0x18 -ge $bytes.Length) { return @() }
    $magic  = [BitConverter]::ToUInt16($bytes, $peOff + 0x18)
    $optOff = $peOff + 0x18
    if ($magic -eq 0x20B) { $importRva = [BitConverter]::ToInt32($bytes, $optOff + 0x78) }
    else { $importRva = [BitConverter]::ToInt32($bytes, $optOff + 0x68) }
    if ($importRva -le 0) { return @() }

    $numSec = [BitConverter]::ToUInt16($bytes, $peOff + 0x6)
    $secOff = $optOff + [BitConverter]::ToUInt16($bytes, $peOff + 0x14)

    $rva2off = {
        param($rva)
        for ($i = 0; $i -lt $numSec; $i++) {
            $s = $secOff + $i * 40
            $vaddr = [BitConverter]::ToInt32($bytes, $s + 12)
            $vsize = [BitConverter]::ToInt32($bytes, $s + 8)
            $rptr  = [BitConverter]::ToInt32($bytes, $s + 20)
            if ($rva -ge $vaddr -and $rva -lt ($vaddr + $vsize)) { return $rptr + ($rva - $vaddr) }
        }
        return -1
    }

    $names = @()
    $off = & $rva2off $importRva
    if ($off -lt 0) { return @() }
    while ($off + 20 -le $bytes.Length) {
        $nameRva = [BitConverter]::ToInt32($bytes, $off + 12)
        if ($nameRva -eq 0) { break }
        $nameOff = & $rva2off $nameRva
        if ($nameOff -lt 0) { break }
        $end = $nameOff
        while ($end -lt $bytes.Length -and $bytes[$end] -ne 0) { $end++ }
        $names += [Text.Encoding]::ASCII.GetString($bytes, $nameOff, $end - $nameOff)
        $off += 20
    }
    return $names
}

$queue = [System.Collections.Generic.Queue[string]]::new()
foreach ($e in $exes) { $queue.Enqueue((Join-Path $binDir $e)) }
$copied = @{}
while ($queue.Count -gt 0) {
    $cur = $queue.Dequeue()
    foreach ($dll in (Get-PeImports $cur)) {
        $lower = $dll.ToLower()
        if ($copied.ContainsKey($lower)) { continue }
        if ($lower -notmatch '^(lib|qt6|zlib)') { continue }
        $cand = Join-Path $mingw $dll
        if (-not (Test-Path $cand)) { continue }
        Copy-Item $cand (Join-Path $binDir $dll)
        $copied[$lower] = $true
        $queue.Enqueue((Join-Path $binDir $dll))
    }
}
Write-Ok "$($copied.Count) DLLs"

# -- 5. server static assets -------------------------------------------------
# Critical: console/ and admin/ were previously missing, causing 404.
Write-Step 'Collecting server static assets (console / admin / website / assets)...'
foreach ($d in @('console', 'admin', 'website', 'assets')) {
    $from = Join-Path $srcArchive $d
    if (-not (Test-Path $from)) { throw "Missing static asset dir: $from" }
    Copy-Item $from (Join-Path $binDir $d) -Recurse -Force
    $n = (Get-ChildItem (Join-Path $binDir $d) -Recurse -File | Measure-Object).Count
    Write-Ok "$d ($n files)"
}

# -- 6. licenses / docs ------------------------------------------------------
Write-Step 'Collecting licenses and docs...'
foreach ($f in @('THIRD_PARTY-NOTICES-RUST.md', 'README.md', 'PORTING.md', 'CLOUD-SETUP.md')) {
    $p = Join-Path $rust2 $f
    if (Test-Path $p) { Copy-Item $p (Join-Path $stage $f) }
}
foreach ($f in @('LICENSE', 'THIRD_PARTY-NOTICES.txt', 'THIRD_PARTY-NOTICES-GPL-3.0.txt',
                 'THIRD_PARTY-NOTICES-LGPL-2.1.txt', 'THIRD_PARTY-NOTICES-LGPL-3.0.txt',
                 'SECURITY.md', 'OPENSOURCE_REPORT.md')) {
    $p = Join-Path $repo $f
    if (Test-Path $p) { Copy-Item $p (Join-Path $stage $f) }
}
Write-Ok 'docs'

# -- 7. self check -----------------------------------------------------------
Write-Step 'Release self check...'
# Staging dir may hold runtime artifacts if kun-server was started from it.
# They must never ship: that would leak the developer's user data.
foreach ($junk in @('database.sqlite', 'database.sqlite-wal', 'database.sqlite-shm',
                    '.runtime', 'client-logs', 'config.local.json')) {
    $p = Join-Path $binDir $junk
    if (Test-Path $p) {
        Remove-Item $p -Recurse -Force
        Write-Warn2 "removed runtime artifact: $junk"
    }
}
$mustExist = @(
    'bin\kun-ui.exe', 'bin\kunclient-cli.exe', 'bin\kun-server.exe', 'bin\kun-website.exe',
    'bin\console\index.html', 'bin\console\console.css', 'bin\console\console.js',
    'bin\admin\index.html', 'bin\admin\admin.js',
    'bin\website\index.html',
    'bin\assets\favicon.ico'
)
$missing = @()
foreach ($rel in $mustExist) {
    if (-not (Test-Path (Join-Path $stage $rel))) { $missing += $rel }
}
if ($missing.Count -gt 0) {
    Write-Warn2 'missing files (their server routes would 404):'
    $missing | ForEach-Object { Write-Host "      x $_" -ForegroundColor Red }
    throw "self check failed: $($missing.Count) required files missing"
}
Write-Ok "self check passed ($($mustExist.Count) required files)"

# console/index.html must reference css/js that actually exist
$consoleHtml = Get-Content (Join-Path $binDir 'console\index.html') -Raw
foreach ($ref in [regex]::Matches($consoleHtml, '(?:href|src)="\./([^"]+)"')) {
    $rel = $ref.Groups[1].Value
    $p = Join-Path $binDir ("console\" + $rel)
    if (-not (Test-Path $p)) { throw "console/index.html references missing file: $rel" }
}
Write-Ok 'console asset references consistent'

# -- 8. zip ------------------------------------------------------------------
if (-not $NoZip) {
    Write-Step 'Creating zip...'
    New-Item -ItemType Directory -Path $dist -Force | Out-Null
    $zip = Join-Path $dist "$name.zip"
    if (Test-Path $zip) { Remove-Item $zip -Force }
    Compress-Archive -Path $stage -DestinationPath $zip -CompressionLevel Optimal
    $mb = [math]::Round((Get-Item $zip).Length / 1MB, 1)
    $hash = (Get-FileHash $zip -Algorithm SHA256).Hash.ToLower()
    Write-Ok "$zip ($mb MB)"
    "$hash  $name.zip" | Set-Content (Join-Path $dist "$name-SHA256.txt") -Encoding UTF8
    Write-Ok "SHA256: $hash"
} else {
    Write-Warn2 'skipping zip (-NoZip), staging dir only'
}

Write-Host ''
Write-Host "Done: $stage" -ForegroundColor Green
Write-Host 'Server deploy = copy bin\ to the target machine; kun-server.exe reads console/admin/website/assets from its own directory.' -ForegroundColor Gray
