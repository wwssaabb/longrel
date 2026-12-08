#!/usr/bin/env bash
# G4：下载 WiX 6.0.2 CLI 与三个扩展（Firewall / UI / Util）到本地。
# 不需要 .NET SDK —— 直接用 dotnet 运行时执行 wix.dll。
#
# 供应链安全（P1-33 / P0-2）：
#   - curl -f：404/5xx 直接失败，不把 HTML 存成 .nupkg
#   - SHA-512 pin：四个包的哈希固化在下方，下载后逐个校验，防 CDN 篡改/降级攻击
#   - 更新版本时必须同时更新哈希（先人工核对 NuGet 官方页面）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/build-deps/wix/tools"
PROXY="${WIX_PROXY:-}"   # 默认直连；需要代理时显式设置 WIX_PROXY=http://host:port
BASE="https://api.nuget.org/v3-flatcontainer"

# name|version|目标目录|输出文件名|SHA-512(base64)
PINS=(
  "wix|6.0.2|wix-root|wix.nupkg|tFNuznTcfqAdXICYE0VpFPZQ0CYHpw/uwIdXQtNHVlFGcwFmWTF3iEELxU1HrrobEx8TZ6zMfyroG9B/5DVg5g=="
  "wixtoolset.firewall.wixext|6.0.2|firewall-ext|WixToolset.Firewall.wixext.nupkg|ubUn2OM8Ul7nlkwbprHnXZ5EVWFfzXskkG408jWwGPVoIfj2TYHf9AYsrdLbCGGZQAkDUgr7ApAgJRSt33NGDQ=="
  "wixtoolset.ui.wixext|6.0.2|ui-ext|WixToolset.UI.wixext.nupkg|dpr1yTh5OTcNlLKia1o3JWD2wU3CnfFHzuA3FKyRbRGY3vMIPkvdlh2Cx7BBRGXVPB2Fz9BlRFaltI0Gf3s8wA=="
  "wixtoolset.util.wixext|6.0.2|util-ext|WixToolset.Util.wixext.nupkg|CZoiT0Gs5/xkO64o2i1gS6uCpnxqLjkgJVRFwWKTmy7vSOpUdY4UltCdGNBngTj/A4I4oNs4uGjo9965A7vMPg=="
)

mkdir -p "$DEST"

fetch() {
  local pkg="$1" ver="$2" dir="$3" out="$4" expect="$5"
  mkdir -p "$DEST/$dir"
  local url="$BASE/$pkg/$ver/$pkg.$ver.nupkg"
  echo "下载 $pkg $ver ..."
  if [ -n "$PROXY" ]; then
    curl -fsSL -x "$PROXY" --max-time 180 -o "$DEST/$out" "$url"
  else
    curl -fsSL --max-time 180 -o "$DEST/$out" "$url"
  fi
  local actual
  actual="$(openssl dgst -sha512 -binary "$DEST/$out" | openssl base64 -A)"
  if [ "$actual" != "$expect" ]; then
    echo "错误：$pkg $ver SHA-512 校验失败，拒绝解压执行" >&2
    echo "  期望 $expect" >&2
    echo "  实际 $actual" >&2
    rm -f "$DEST/$out"
    return 1
  fi
  echo "  SHA-512 校验通过"
  unzip -o -q "$DEST/$out" -d "$DEST/$dir"
}

for pin in "${PINS[@]}"; do
  IFS='|' read -r pkg ver dir out sha <<< "$pin"
  fetch "$pkg" "$ver" "$dir" "$out" "$sha"
done

echo "验证："
dotnet "$DEST/wix-root/tools/net6.0/any/wix.dll" --version
echo "完成。WiX 工具在 $DEST"
