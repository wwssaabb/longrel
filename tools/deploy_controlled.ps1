# Longrel 一键部署（被控端）——双击本目录的「一键-被控端.bat」即可
# 作用：写配置 → 启动 launcher → 等组件拉起 → 打印端口/进程自检结果
$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $dir

Write-Host "== Longrel 被控端一键启动 ==" -ForegroundColor Cyan

# 1) 写配置：被控端 + 允许局域网连入 + 默认热键
$cfgDir = Join-Path $env:APPDATA 'Longrel'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
$cfg = [ordered]@{
  role              = 'controlled'
  peer_address      = ''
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
# 关键：必须不带 BOM 写盘。带 BOM 的 JSON 会让 launcher 解析失败，
# 回退到默认配置（role=controller）→ 报"控制端必须先填写对端地址"。
$json = $cfg | ConvertTo-Json -Depth 6
[System.IO.File]::WriteAllText($cfgPath, $json, (New-Object System.Text.UTF8Encoding($false)))
Write-Host "配置已写入: $cfgPath" -ForegroundColor Green

# 2) 启动 launcher（已在运行则先结束，避免旧配置生效）
Get-Process -Name 'kvm-launcher','rustdesk','kvm-bridge','deskflow-core' -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 2
Start-Process -FilePath (Join-Path $dir 'kvm-launcher.exe') -WorkingDirectory $dir
Write-Host "launcher 已启动，等待组件拉起（最多 40 秒）..." -ForegroundColor Yellow
$deadline = (Get-Date).AddSeconds(40)
do {
  Start-Sleep -Seconds 2
  $up = (netstat -ano | Select-String ":21118\s.*LISTENING" | Select-Object -First 1)
} while (-not $up -and (Get-Date) -lt $deadline)
Start-Sleep -Seconds 2

# 3) 自检
Write-Host "`n== 自检结果 ==" -ForegroundColor Cyan
$ok = $true
foreach ($p in 21118, 38117, 38118) {
  $line = (netstat -ano | Select-String ":$p\s.*LISTENING" | Select-Object -First 1)
  if ($line) { Write-Host ("  [通过] 端口 {0} 监听中" -f $p) -ForegroundColor Green }
  else { Write-Host ("  [失败] 端口 {0} 未监听" -f $p) -ForegroundColor Red; $ok = $false }
}
foreach ($n in 'rustdesk','kvm-bridge','deskflow-core') {
  $proc = Get-Process -Name $n -ErrorAction SilentlyContinue
  if ($proc) { Write-Host ("  [通过] 进程 {0} 运行中 (PID {1})" -f $n, $proc.Id) -ForegroundColor Green }
  else { Write-Host ("  [失败] 进程 {0} 未运行" -f $n) -ForegroundColor Red; $ok = $false }
}

Write-Host "`n本机 IP：" -NoNewline
(Get-NetIPAddress -AddressFamily IPv4 | Where-Object { $_.IPAddress -notlike '127.*' -and $_.IPAddress -notlike '169.254.*' } | Select-Object -ExpandProperty IPAddress) -join ', ' | Write-Host

if ($ok) {
  Write-Host "`n全部通过：这台机器已可被控制端连接。" -ForegroundColor Green
  Write-Host "请把上面这行「本机 IP」和三个端口 通过的结果截图发给对方。" -ForegroundColor Green
} else {
  Write-Host "`n有项目未通过，请把以上整段输出截图反馈。" -ForegroundColor Red
  Write-Host "常见原因：RustDesk 配置里 stop-service=Y（本脚本已自动写 N）；或缺少 Qt 插件 platforms\qwindows.dll。" -ForegroundColor Yellow
}
Write-Host ""
