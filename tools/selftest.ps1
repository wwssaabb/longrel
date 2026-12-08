# Longrel 自连验证（单机）—— 不需要第二台机器
# 作用：以被控端启动 → 用 RustDesk 连本机 127.0.0.1:21118 → 判定能否建立远程会话
# 用途：证明"软件与外设链路没问题，连不上是对端/网络问题"
$ErrorActionPreference = 'Continue'
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch {}
$dir = Split-Path -Parent $MyInvocation.MyCommand.Path
Set-Location $dir

Write-Host "== Longrel 单机自连验证 ==" -ForegroundColor Cyan

# 1) 被控端配置（无 BOM 写入）
$cfgDir = Join-Path $env:APPDATA 'Longrel'
New-Item -ItemType Directory -Force -Path $cfgDir | Out-Null
$cfgPath = Join-Path $cfgDir 'config.json'
$cfg = [ordered]@{
  role = 'controlled'; peer_address = ''; seat_limit = 3
  hotkeys = [ordered]@{ 'switch' = 'Ctrl+Alt+Scroll'; 'seat_0' = 'Ctrl+Alt+0'; 'seat_1' = 'Ctrl+Alt+1'; 'seat_2' = 'Ctrl+Alt+2' }
  autostart = $false; start_minimized = $true; no_unmount_confirm = $true
  mapping_only = $false; lan_control = $true; seats = @(); components = @{}; schema_version = 1
  rustdesk_path = (Join-Path $dir 'rustdesk')
}
[System.IO.File]::WriteAllText($cfgPath, ($cfg | ConvertTo-Json -Depth 6), (New-Object System.Text.UTF8Encoding($false)))

# 2) 启动并等 21118
Get-Process -Name 'kvm-launcher','rustdesk','kvm-bridge','deskflow-core' -ErrorAction SilentlyContinue | Stop-Process -Force
Start-Sleep -Seconds 2
Start-Process -FilePath (Join-Path $dir 'kvm-launcher.exe') -WorkingDirectory $dir
Write-Host "等待被控端就绪（最多 40 秒）..." -ForegroundColor Yellow
$deadline = (Get-Date).AddSeconds(40)
do { Start-Sleep -Seconds 2; $up = netstat -ano | Select-String ":21118\s.*LISTENING" } while (-not $up -and (Get-Date) -lt $deadline)
if (-not $up) { Write-Host "[失败] 21118 未监听，先修被控端" -ForegroundColor Red; exit 1 }
Write-Host "[通过] 21118 已在监听" -ForegroundColor Green

# 3) 自连
# 清掉代理环境变量：Start-Process 在 HTTPS_PROXY/https_proxy 大小写并存时会报
# "已添加项。字典中的关键字" 而启动失败。
foreach ($k in 'HTTPS_PROXY','https_proxy','HTTP_PROXY','http_proxy','ALL_PROXY','all_proxy') {
  Try { Remove-Item -Path ("Env:" + $k) -ErrorAction Stop } Catch {}
}
$rd = Join-Path $dir 'rustdesk\rustdesk.exe'
Start-Process -FilePath $rd -ArgumentList '--connect','127.0.0.1:21118' -WorkingDirectory (Join-Path $dir 'rustdesk')
Write-Host "已发起自连，观察 15 秒（看本机 21118 是否建立连接）..." -ForegroundColor Yellow

# 4) 判定：轮询 netstat，出现到 21118 的 ESTABLISHED 即视为会话建立
$deadline = (Get-Date).AddSeconds(15)
$est = $null
do {
  Start-Sleep -Seconds 2
  $est = netstat -ano | Select-String ":21118\s.*ESTABLISHED"
} while (-not $est -and (Get-Date) -lt $deadline)

if ($est) {
  Write-Host "[通过] 远程会话已建立（到 21118 的连接为 ESTABLISHED）：" -ForegroundColor Green
  $est | Select-Object -First 3 | ForEach-Object { Write-Host ("     " + $_.Line.Trim()) }
  Write-Host "`n结论：软件链路正常。跨机连不上时，问题在对端未启动或网络不通。" -ForegroundColor Green
  Start-Sleep -Seconds 3
  Get-Process -Name rustdesk -ErrorAction SilentlyContinue |
    Where-Object { $_.Id -ne (Get-Process -Name rustdesk -ErrorAction SilentlyContinue | Select-Object -First 1).Id } |
    Stop-Process -Force -ErrorAction SilentlyContinue
} else {
  Write-Host "[失败] 15 秒内未建立到 21118 的连接。可能原因：RustDesk 拒绝自连（正常产品限制）。" -ForegroundColor Yellow
  Write-Host "     如本机有第二台设备，请改用 一键-控制端.bat 输入对端 IP 验证。" -ForegroundColor Yellow
}
Write-Host ""
