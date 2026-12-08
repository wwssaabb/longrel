#!/usr/bin/env bash
# 交付构建：一条命令产出可直接分发的组件（防止漏 feature / 漏 dll）
#
# 教训（2026-12-09）：曾用 `cargo build --release -p kvm-bridge` 直接出包，
# 结果 bridge 没编 app-windows/local-capture → 运行时报 no_window_provider、
# 本机采集未编译 → 应用映射"看得见窗口、挂不上、没画面"。
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/out/release"
export PATH="/c/msys64/mingw64/bin:$HOME/.cargo/bin:$PATH"
export RUSTUP_TOOLCHAIN=stable-x86_64-pc-windows-gnu

echo "== 1/3 构建 launcher =="
cargo build --release -p kvm-launcher

echo "== 2/3 构建 bridge（必须带 app-windows + local-capture）=="
cargo build --release -p kvm-bridge --features app-windows,local-capture

echo "== 3/3 同步到 out/release =="
mkdir -p "$OUT"
cp "$ROOT/target/release/kvm-launcher.exe" "$OUT/"
cp "$ROOT/target/release/kvm-bridge.exe" "$OUT/"
cp "$ROOT/ui-product/index.html" "$OUT/"

echo "== 校验 feature 是否真的编进去了 =="
"$OUT/kvm-bridge.exe" --control-bind 127.0.0.1:38999 > /tmp/_buildcheck.log 2>&1 &
BPID=$!
sleep 3
kill $BPID 2>/dev/null || true
if grep -q "应用映射窗口枚举已启用" /tmp/_buildcheck.log && grep -q "本机采集已启用" /tmp/_buildcheck.log; then
  echo "   [通过] 窗口枚举 + 本机采集均已启用"
else
  echo "   [失败] feature 未生效，拒绝出包："
  head -8 /tmp/_buildcheck.log
  exit 1
fi
echo "完成：$OUT"
