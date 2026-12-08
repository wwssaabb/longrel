# Longrel 一键部署（控制端）——双击「一键-控制端.bat」，按提示输入对端 IP
# 作用：写配置 → 启动 launcher → 自动连接对端 21118 → 打印结果
$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $dir

Write-Host "== Longrel 控制端一键启动 ==" -ForegroundColor Cyan
$peer = Read-Host "请输入被控端 IP（例如 192.168.0.38），直接回车取消"
if ([string]::IsNullOrWhiteSpace($peer)) { Write-Host "已取消"; exit 0 }
$peer = $peer.Trim()

# 1) 写配置：控制端 + 填对端地址
$cfgDir = Join-Path $env:APPDATA 'Longrel'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
$cfg = [ordered]@{
  role              = 'controller'
  peer_address      = $peer
  seat_limit        = 3
  hotkeys           = [ordered]@{
    'switch' = 'Ctrl+Alt+Scroll'
    'seat_0' = 'Ctrl+Alt+0'
    'seat_1' = 'Ctrl+Alt+1'
    'seat_2' = 'Ctrl+Alt+2'
  }
  autostart         = $false
  start_minimized   = $true
  no_unmount_confirm = $true
  mapping_only      = $false
  lan_control       = $true
  seats             = @()
  components        = @{}
  schema_version    = 1
  rustdesk_path     = (Join-Path $dir 'rustdesk')
}
# 关键：必须不带 BOM 写盘（带 BOM 会让 launcher 解析失败并回退默认配置）。
$json = $cfg | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($cfgPath, $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Host "配置已写入（对端 $peer）" -ForegroundColor Green

# 2) 先探对端 21118
Write-Host "探测 $peer:21118 ..." -NoNewline
$t = Test-NetConnection -ComputerName $peer -Port 21118 -InformationLevel Quiet -WarningAction SilentlyContinue
if ($t) { Write-Host " 可达" -ForegroundColor Green } else { Write-Host " 不可达（请先确认被控端已启动且在同一局域网）" -ForegroundColor Red }

# 3) 启动 launcher
Get-Process -Name 'kvm-launcher','rustdesk','kvm-bridge','deskflow-core' -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 2
Start-Process -FilePath (Join-Path $dir 'kvm-launcher.exe') -WorkingDirectory $dir
Write-Host "launcher 已启动，等待自动连接（最多 30 秒）..." -ForegroundColor Yellow
$deadline = (Get-Date).AddSeconds(30)
do {
  Start-Sleep -Seconds 2
  $conn = (netstat -ano | Select-String ":21118\s.*ESTABLISHED" | Select-Object -First 1)
} while (-not $conn -and (Get-Date) -lt $deadline)

# 4) 自检：launcher 是否按 --connect 拉起 rustdesk、是否建立了到 21118 的连接
Write-Host "`n== 自检结果 ==" -ForegroundColor Cyan
$rd = Get-CimInstance Win32_Process -Filter "name='rustdesk.exe'" | Select-Object -First 1
if ($rd) {
  if ($rd.CommandLine -match '--connect') {
    Write-Host ("  [通过] RustDesk 已按 --connect 拉起：{0}" -f $rd.CommandLine) -ForegroundColor Green
  } else {
    Write-Host ("  [注意] RustDesk 未带 --connect：{0}" -f $rd.CommandLine) -ForegroundColor Yellow
  }
} else { Write-Host "  [失败] RustDesk 未运行" -ForegroundColor Red }

$est = netstat -ano | Select-String ":21118\s.*ESTABLISHED"
if ($est) { Write-Host "  [通过] 已与对端 21118 建立连接：" -ForegroundColor Green; $est | ForEach-Object { Write-Host ("     " + $_.Line.Trim()) } }
else { Write-Host "  [失败] 尚未与对端 21118 建立连接" -ForegroundColor Red }

Write-Host "`n如未连接：确认被控端那边三个端口都为「通过」，且两台机器在同一局域网。" -ForegroundColor Yellow
Write-Host ""
