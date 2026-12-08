#!/usr/bin/env bash
# G4 构建脚本：收集组件产物 → 生成 WiX 清单 → 编译 Longrel.msi
# 前置：
#   1) launcher 已构建：cd launcher/src-tauri && cargo build -p kvm-launcher
#   2) bridge 已构建：cd bridge && cargo +stable build --release --features app-windows
#      （app-windows 透传 kvm-appstream/wgc-real，注入 Win32 真窗口枚举；
#        该 feature 需 stable 1.85+。不带此 feature 构建则应用映射刷新会回 no_window_provider。
#        见 generate_wxs.py 选 debug/release）
#      F6 帧通道端口 38118（appstream::FRAME_PORT，与控制通道 38117 分离），
#      MSI 里已有 localSubnet 入站规则。bridge 默认只绑回环；跨机需以
#      frame-lan 参数启动（帧通道无鉴权，仅限受信局域网）。
#   3) deskflow 已编译到 vendor/deskflow/build/bin
#   4) WiX 工具已下载到 build-deps/wix/tools（见 docs/G4-INSTALLER-IMPLEMENTATION.md）
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PROFILE="${BUILD_PROFILE:-release}"   # debug 构建用 BUILD_PROFILE=debug，默认 release
WIX="$ROOT/build-deps/wix/tools/wix-root/tools/net6.0/any/wix.dll"
EXT="$ROOT/build-deps/wix/tools"
OUT="$ROOT/installer/out/Longrel.msi"

echo "[1/4] 检查 WiX 工具..."
if [ ! -f "$WIX" ]; then
  echo "错误：WiX 工具不存在，请先运行 installer/fetch-wix.sh" >&2
  exit 1
fi

echo "[2/4] 生成文件清单（profile=$PROFILE）..."
python "$ROOT/installer/generate_wxs.py" --profile "$PROFILE"

# 版本单一源：从 Cargo.toml 提取，避免 MSI/CLI/launcher 四处版本漂移
VERSION="$(python - "$ROOT" <<'PY'
import sys, re
from pathlib import Path
toml = (Path(sys.argv[1]) / "Cargo.toml").read_text(encoding="utf-8")
m = re.search(r'^\[workspace\.package\][\s\S]*?^version\s*=\s*"([^"]+)"', toml, re.M)
if not m:
    sys.exit("无法从 Cargo.toml 提取 workspace version")
print(m.group(1))
PY
)"
MSI_VERSION="${VERSION}.0"
echo "  版本：$VERSION (MSI: $MSI_VERSION)"

echo "[3/4] 校验源文件..."
python - "$ROOT" <<'PY'
import sys, re, os
root = sys.argv[1]
p = os.path.join(root, "installer", "LongrelFiles.wxs")
missing = []
for m in re.finditer(r'Source="([^"]+)"', open(p, encoding='utf-8').read()):
    src = m.group(1).replace("\\", "/")
    if not os.path.isfile(src if os.path.isabs(src) else os.path.join(root, src)):
        missing.append(src)
if missing:
    print("源文件缺失，先构建对应组件：", file=sys.stderr)
    for s in missing:
        print("  " + s, file=sys.stderr)
    sys.exit(1)
print("  所有源文件就位")
PY

echo "[4/4] 编译 MSI..."
rm -f "$OUT"
dotnet "$WIX" build \
  "$ROOT/installer/Longrel.wxs" "$ROOT/installer/LongrelFiles.wxs" \
  -arch x64 \
  -d Version="$MSI_VERSION" \
  -d IconPath="$ROOT/launcher/src-tauri/icons/app.ico" \
  -d LicenseRtf="$ROOT/installer/license.rtf" \
  -ext "$EXT/firewall-ext/wixext6/WixToolset.Firewall.wixext.dll" \
  -ext "$EXT/ui-ext/wixext6/WixToolset.UI.wixext.dll" \
  -ext "$EXT/util-ext/wixext6/WixToolset.Util.wixext.dll" \
  -out "$OUT"

echo "完成: $OUT ($(du -h "$OUT" | cut -f1))"
