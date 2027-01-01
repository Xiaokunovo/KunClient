param(
    [switch]$NoUpx,
    [switch]$NoBuild,
    # 留空保持历史输出位置；发布加固构建可指向独立目录并加后缀，避免覆盖已发布版本。
    [string]$OutputDir = '',
    [string]$ArtifactSuffix = ''
)
# 单文件 exe 打包（测试版 1.0.0 线，独立于 src/rust2 的 build-single-exe.sh）
#
#   1. platform-tools + scrcpy 打成 KCB2 资源包（solid XZ，x86 BCJ + LZMA2）并计算 SHA-256（资源取自 rust2/dist 的分层包）
#   2. cargo build --release -p kun-ui，把资源包摘要编入程序，启动展开前强制核对
#   3. strip → UPX（必须先压主程序，再追加资源包；反过来 UPX 会拒绝/压坏）
#   4. 追加同一份 XZ 资源包 + 24 字节尾部索引（offset u64 | size u64 | "KCEMBED1"）
#   5. 脱环境冒烟：--version 出 JSON；GUI 启动 10 秒不崩；KUN_STATE_ROOT 隔离目录里真的展开出 adb.exe / scrcpy.exe
$ErrorActionPreference = 'Stop'
$SRC = 'E:\flashtool\src\beta-1.0'
$MSYS = 'E:\msys64'
$UPX = "$MSYS\ucrt64\bin\upx.exe"
$STRIP = "$MSYS\mingw64\bin\strip.exe"
$PY = "$MSYS\mingw64\bin\python.exe"
$ASSETS = 'E:\flashtool\src\rust2\dist\KunClient-Rust-1.0.0-beta-20261212-free-20261215\bin\assets'

$env:PATH = "$MSYS\mingw64\bin;" + "$env:USERPROFILE\.cargo\bin;" + $env:PATH
$ver = (Select-String -Path "$SRC\Cargo.toml" -Pattern '^version\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value
if ($NoBuild) { Write-Host "[-NoBuild 已停用] 资源摘要必须与同次编译绑定；请完整重新构建 kun-ui。"; exit 1 }
if ([string]::IsNullOrWhiteSpace($OutputDir)) { $outDir = "$SRC\dist-single" } else { $outDir = $OutputDir }
$artifactName = "KunClient-$ver$ArtifactSuffix.exe"
$outExe = Join-Path $outDir $artifactName
$bundle = "$SRC\target\kun-ui-$ver-$PID-bundle.kcx"
Write-Host "[1/5] 版本 $ver · 输出 $outExe"

Write-Host "[2/5] 先生成资源包（KCB2 XZ）并计算固定 SHA-256（供编译期嵌入）"
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
& $PY "$SRC\pack-single.py" $ASSETS $bundle "$SRC\rootkit"
if ($LASTEXITCODE -ne 0) { Write-Host "资源 ZIP 打包失败"; exit 1 }
$bundleHash = (Get-FileHash $bundle -Algorithm SHA256).Hash.ToLower()
$env:KUN_EMBED_BUNDLE_SHA256 = $bundleHash
Write-Host "  资源摘要：$bundleHash"

Write-Host "[3/5] cargo build --release -p kun-ui（含固定资源摘要）"
Push-Location $SRC
# Windows PowerShell 5.1 + ErrorActionPreference=Stop 会把原生命令写到 stderr 的
# 普通进度（Compiling ...）当成终止错误；这里经 cmd 合并 stderr，退出码仍由 cargo 决定。
cmd /c "cargo build --locked --release -p kun-ui 2>&1"
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { Write-Host "cargo build 失败 ($code)"; exit 1 }

$srcExe = "$SRC\target\release\kun-ui.exe"
if (-not (Test-Path $srcExe)) { Write-Host "缺构建产物：$srcExe"; exit 1 }
New-Item -ItemType Directory -Force -Path $outDir | Out-Null
Copy-Item $srcExe $outExe -Force

Write-Host "[4/5] strip + UPX"
& $STRIP $outExe 2>$null
$before = (Get-Item $outExe).Length
if (-not $NoUpx) {
    & $UPX --best --lzma --quiet $outExe
    if ($LASTEXITCODE -ne 0) { Write-Host "UPX 压缩失败 ($LASTEXITCODE)"; exit 1 }
}
Write-Host ("  程序本体：{0} → {1} 字节" -f $before, (Get-Item $outExe).Length)

Write-Host "[5/5] 追加资源包 + 尾部索引"
$offset = (Get-Item $outExe).Length
$size = (Get-Item $bundle).Length
$fs = [IO.File]::Open($outExe, 'Append', 'Write')
try {
    $bytes = [IO.File]::ReadAllBytes($bundle)
    $fs.Write($bytes, 0, $bytes.Length)
    $tail = New-Object byte[] 24
    [BitConverter]::GetBytes([uint64]$offset).CopyTo($tail, 0)
    [BitConverter]::GetBytes([uint64]$size).CopyTo($tail, 8)
    [Text.Encoding]::ASCII.GetBytes('KCEMBED1').CopyTo($tail, 16)
    $fs.Write($tail, 0, 24)
} finally { $fs.Close() }
Remove-Item $bundle -Force
Write-Host "  offset=$offset size=$size，新文件 $((Get-Item $outExe).Length) 字节"

Write-Host "[5/5] 脱环境冒烟（隔离 KUN_STATE_ROOT）"
# 隔离状态目录放在 E:\flashtool\tmp 下：部分机器的 %TEMP% / target 目录带拒绝建子目录的 ACL（os error 5），
# 而实际默认状态目录 %LOCALAPPDATA%\KunClientState 不受影响；这里只验证资源展开逻辑。
$smoke = Join-Path 'E:\flashtool\tmp' ("kc-beta-smoke-" + [Guid]::NewGuid().ToString('N').Substring(0,8))
New-Item -ItemType Directory -Force -Path $smoke | Out-Null
$cleanPath = ($env:PATH -split ';' | Where-Object { $_ -notmatch 'msys64\\(mingw64|ucrt64|usr)\\bin' -and $_ -notmatch '\.cargo\\bin' }) -join ';'
$oldPath = $env:PATH; $oldRoot = $env:KUN_STATE_ROOT; $oldPrev = $env:KUN_UI_PREVIEW
$env:PATH = $cleanPath; $env:KUN_STATE_ROOT = $smoke; $env:KUN_UI_PREVIEW = $null

# ① CLI busybox 模式
$cliOut = & $outExe --version 2>&1 | Out-String
Write-Host ("  --version → " + ($cliOut -replace "`r?`n", ' ').Substring(0, [Math]::Min(120, $cliOut.Length)))
if ($cliOut -notmatch '"version"') { Write-Host "  ✗ CLI 模式不可用"; $env:PATH = $oldPath; $env:KUN_STATE_ROOT = $oldRoot; exit 1 }
Write-Host "  CLI/busybox 模式 ✓"

# ② GUI 启动 → 触发内嵌资源展开（debug 预览跳过登录；这里只验证进程 10 秒不崩 + 工具落地）
$p = Start-Process -FilePath $outExe -PassThru
Start-Sleep -Seconds 10
$alive = -not $p.HasExited
if ($alive) { $p.Kill() }
Write-Host "  GUI 启动 10 秒未崩：$alive"
if (-not $alive) { $env:PATH = $oldPath; $env:KUN_STATE_ROOT = $oldRoot; exit 1 }

# ③ 资源已展开
$adb = Join-Path $smoke 'cache\platform-tools\adb.exe'
$scrcpy = Join-Path $smoke 'cache\scrcpy\scrcpy.exe'
$rkMb = Join-Path $smoke 'cache\rootkit\magiskboot.exe'
$rkKsu = Join-Path $smoke 'cache\rootkit\ksud.exe'
$rkKp = Join-Path $smoke 'cache\rootkit\kptools.exe'
$rkAlpha = Join-Path $smoke 'cache\rootkit\magisk-alpha\arm64-v8a\magiskinit'
$rkNext = Join-Path $smoke 'cache\rootkit\kernelsu-next\arm64-v8a\ksuinit'
$rkSuki = Join-Path $smoke 'cache\rootkit\sukisu\arm64-v8a\ksuinit'
$rkSukiKg5 = Join-Path $smoke 'cache\rootkit\sukisu\arm64-v8a\android17-6.18-kg5_kernelsu.ko'
$rkSukiKg6 = Join-Path $smoke 'cache\rootkit\sukisu\arm64-v8a\android17-6.18-kg6_kernelsu.ko'
if ((Test-Path $adb) -and (Test-Path $scrcpy) -and (Test-Path $rkMb) -and (Test-Path $rkKsu) -and (Test-Path $rkKp) -and (Test-Path $rkAlpha) -and (Test-Path $rkNext) -and (Test-Path $rkSuki) -and (Test-Path $rkSukiKg5) -and (Test-Path $rkSukiKg6)) {
    $n = (Get-ChildItem (Join-Path $smoke 'cache') -Recurse -File).Count
    Write-Host "  随包工具已展开 ✓（cache 下 $n 个文件）"
} else {
    Write-Host "  ✗ 未展开随包工具：adb=$(Test-Path $adb) scrcpy=$(Test-Path $scrcpy)"
    $env:PATH = $oldPath; $env:KUN_STATE_ROOT = $oldRoot; exit 1
}

$env:PATH = $oldPath; $env:KUN_STATE_ROOT = $oldRoot; $env:KUN_UI_PREVIEW = $oldPrev
Remove-Item -Recurse -Force $smoke -ErrorAction SilentlyContinue

$sha = (Get-FileHash $outExe -Algorithm SHA256).Hash.ToLower()
Set-Content -Path "$outDir\KunClient-$ver$ArtifactSuffix-SHA256.txt" -Value "$sha  $artifactName" -Encoding ascii -NoNewline
Write-Host ""
Write-Host "=== BUILD_SINGLE_DONE ==="
Write-Host "  file  : $outExe"
Write-Host ("  size  : {0:N0} 字节 ({1:N2} MB)" -f (Get-Item $outExe).Length, ((Get-Item $outExe).Length / 1MB))
Write-Host "  sha256: $sha"
