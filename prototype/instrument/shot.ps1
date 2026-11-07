# 无头截图脚本：逐屏抓图到 shots/
# 用法：& .\shot.ps1 -Theme dark [-Only workbench,edl] [-Tag before]
param(
  [string]$Theme = "dark",
  [string]$Only  = "",
  [string]$Tag   = "",
  [int]$Width    = 1560,
  [int]$Height   = 1000
)

$edge = "C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
$root = Split-Path -Parent $MyInvocation.MyCommand.Path
$base = "file:///" + ($root -replace '\\', '/') + "/index.html"
$out  = Join-Path $root "shots"
if ($Tag -ne "") { $out = Join-Path $out $Tag }
New-Item -ItemType Directory -Force -Path $out | Out-Null

$shots = @(
  @{ n = "workbench"; q = "screen=Workbench" },
  @{ n = "edl";       q = "screen=EdlFlash" },
  @{ n = "root";      q = "screen=Y700Root" },
  @{ n = "settings";  q = "screen=Settings" },
  @{ n = "download";  q = "screen=Y700Download" },
  @{ n = "console";   q = "screen=CommandConsole" },
  @{ n = "about";     q = "screen=About" }
)

$want = @()
if ($Only -ne "") { $want = $Only.Split(",") | ForEach-Object { $_.Trim() } }

foreach ($s in $shots) {
  if ($want.Count -gt 0 -and $want -notcontains $s.n) { continue }
  $name = "$Theme-$($s.n).png"
  $png  = Join-Path $out $name
  if (Test-Path $png) { Remove-Item $png -Force }
  # 注意：必须显式拼接。PowerShell 里 "$base?screen=..." 会把 ? 当成变量名的一部分
  $url  = $base + "?" + $s.q + "&theme=" + $Theme + "&static=1"
  $ud   = Join-Path $env:TEMP ("edge-s-" + [guid]::NewGuid().ToString("N"))
  $args = @(
    "--headless=new", "--disable-gpu", "--no-first-run",
    "--user-data-dir=$ud", "--hide-scrollbars",
    "--virtual-time-budget=8000",
    "--window-size=$Width,$Height",
    "--screenshot=$png", $url
  )
  & $edge @args 2>&1 | Out-Null
  if (Test-Path $png) {
    Write-Host ("OK   {0}" -f $name)
  } else {
    & $edge @args 2>&1 | Out-Null
    if (Test-Path $png) { Write-Host ("OK*  {0}" -f $name) } else { Write-Host ("MISS {0}" -f $name) }
  }
  Start-Sleep -Milliseconds 150
}
