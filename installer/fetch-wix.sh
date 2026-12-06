#!/usr/bin/env bash
# G4：下载 WiX 6.0.2 CLI 与三个扩展（Firewall / UI / Util）到本地。
# 不需要 .NET SDK —— 直接用 dotnet 运行时执行 wix.dll。
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEST="$ROOT/build-deps/wix/tools"
PROXY="${WIX_PROXY:-http://127.0.0.1:59508}"   # 代理按需改；直连环境设 WIX_PROXY=""
BASE="https://api.nuget.org/v3-flatcontainer"

mkdir -p "$DEST"

fetch() {
  local pkg="$1" ver="$2" dir="$3" out="$4"
  mkdir -p "$DEST/$dir"
  local url="$BASE/$pkg/$ver/$pkg.$ver.nupkg"
  echo "下载 $pkg $ver ..."
  if [ -n "$PROXY" ]; then
    curl -sS -L -x "$PROXY" --max-time 180 -o "$DEST/$out" "$url"
  else
    curl -sS -L --max-time 180 -o "$DEST/$out" "$url"
  fi
  unzip -o -q "$DEST/$out" -d "$DEST/$dir"
}

fetch wix 6.0.2 wix-root wix.nupkg
fetch wixtoolset.firewall.wixext 6.0.2 firewall-ext WixToolset.Firewall.wixext.nupkg
fetch wixtoolset.ui.wixext 6.0.2 ui-ext WixToolset.UI.wixext.nupkg
fetch wixtoolset.util.wixext 6.0.2 util-ext WixToolset.Util.wixext.nupkg

echo "验证："
dotnet "$DEST/wix-root/tools/net6.0/any/wix.dll" --version
echo "完成。WiX 工具在 $DEST"
