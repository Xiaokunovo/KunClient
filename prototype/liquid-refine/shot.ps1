# 无头截图脚本：逐屏抓图到 shots/
# 用法：& .\shot.ps1 -Theme dark
param([string]$Theme = "dark")

$edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$base = "file:///" + ($root -replace '\\', '/') + "/index.html"
$out  = Join-Path $root "shots"
New-Item -ItemType Directory -Force -Path $out | Out-Null

$shots = @(
  @{ n = "console";  q = "screen=console" },
  @{ n = "edl";      q = "screen=EdlFlash" },
  @{ n = "root";     q = "screen=Y700Root" },
  @{ n = "settings"; q = "screen=Settings" },
  @{ n = "download"; q = "screen=Y700Download" },
  @{ n = "cc";       q = "screen=ControlCenter" },
  @{ n = "island";   q = "screen=console&island=1" },
  @{ n = "about";    q = "screen=About" }
)

foreach ($s in $shots) {
  $name = "$Theme-$($s.n).png"
  $png  = Join-Path $out $name
  if (Test-Path $png) { Remove-Item $png -Force }
  # ⚠️ 必须显式拼接：PowerShell 里 "$base?screen=…" 会把 `?` 当成变量名的一部分
  #    （$base?screen），结果是空串，Edge 打开的是 about:blank，截不出图。
  $url  = $base + "?" + $s.q + "&theme=" + $Theme + "&static=1"
  $ud   = Join-Path $env:TEMP ("edge-s-" + [guid]::NewGuid().ToString("N"))
  & $edge --headless=new --disable-gpu --no-first-run --user-data-dir="$ud" --hide-scrollbars --virtual-time-budget=8000 --window-size=1360,880 --screenshot="$png" $url 2>&1 | Out-Null
  if (Test-Path $png) {
    Write-Host ("OK   {0}" -f $name)
  } else {
    # 偶发不生成，重试一次（MEMORY-ui.md 记录的已知现象）
    & $edge --headless=new --disable-gpu --no-first-run --user-data-dir="$ud" --hide-scrollbars --virtual-time-budget=8000 --window-size=1360,880 --screenshot="$png" $url 2>&1 | Out-Null
    if (Test-Path $png) { Write-Host ("OK*  {0}" -f $name) } else { Write-Host ("MISS {0}" -f $name) }
  }
  Start-Sleep -Milliseconds 200
}
