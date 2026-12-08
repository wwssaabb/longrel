#!/usr/bin/env python3
"""G4: 扫描组件产物，生成 WiX 文件清单片段（LongrelFiles.wxs）。

稳定 GUID 用 UUID5 从相对路径派生——同一路径永远同一 GUID，
增量升级 MSI 时组件身份不变，避免重复安装。

布局必须与 G3 orchestrator.rs 的 install_dir 一致：三个 exe 都在 INSTALLFOLDER 根目录。
Tauri 前端已编译进 kvm-launcher.exe，无需单独安装 ui 文件。

用法：python installer/generate_wxs.py [--out installer/LongrelFiles.wxs] [--profile debug|release]
默认 release：交付未优化的 debug 二进制会让 windows_subsystem 失效（双击弹控制台）。
"""
import argparse
import hashlib
import os
import sys
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NS = uuid.UUID("6f4a1c2e-9b7d-4e83-a5f0-2d8c6e1b4a90")  # 固定命名空间，保证 GUID 稳定

PROFILE = "release"  # 由 main() 的 --profile 覆盖

# (源目录工厂, MSI 目标子路径(用 / 分隔), 只包含的文件名列表；None = 全部文件；recursive=False)
def _cargo_dir(*parts):
    return ROOT.joinpath(*parts) / PROFILE

SOURCES = [
    (lambda: ROOT / "target" / PROFILE, "", ["kvm-launcher.exe"], False),
    (lambda: ROOT / "bridge" / "target" / PROFILE, "", ["kvm-bridge.exe"], False),
    # deskflow-core.exe + Qt6 DLL 放根目录（Windows DLL 从 exe 同目录搜索）
    (lambda: ROOT / "vendor" / "deskflow" / "build" / "bin", "",
     ["deskflow-core.exe", "Qt6Core.dll", "Qt6Gui.dll", "Qt6Network.dll",
      "Qt6Svg.dll", "Qt6Widgets.dll", "dxcompiler.dll", "dxil.dll"], False),
    # Qt 插件递归收集：tls / imageformats / iconengines / platforms / styles 等都要带
    (lambda: ROOT / "vendor" / "deskflow" / "build" / "bin" / "plugins", "plugins", None, True),
    (lambda: ROOT / "build-deps" / "vm", "vendor", ["rustdesk-1.5.3-x86_64.exe"], False),
    (lambda: ROOT / "installer" / "third-party-notices", "licenses", None, False),
]

# VC++ 运行库：deskflow-core.exe 依赖，干净 Win10 上缺失会直接启动失败。
# 如果 build-deps/vcredist 下有 DLL 则一并打进根目录；没有也允许（可由 VC_redist 引导）。
VC_REDIST = ROOT / "build-deps" / "vcredist"


def stable_guid(rel: str) -> str:
    return str(uuid.uuid5(NS, "longrel:" + rel.replace("\\", "/"))).upper()


def wix_id(rel: str) -> str:
    h = hashlib.sha1(rel.encode()).hexdigest()[:8]
    stem = "".join(c for c in Path(rel).stem if c.isalnum() or c == "_")[:24] or "f"
    return f"f_{stem}_{h}"


def dir_id(path: str) -> str:
    parts = [p for p in path.split("/") if p]
    safe = "".join("".join(c for c in p if c.isalnum()) for p in parts)
    return "dir_" + (safe or "root")


def collect():
    """收集打包文件。明确列出的文件缺失一律 SystemExit（fail-closed），
    不再 WARN 跳过——曾实测缺 rustdesk.exe 时生成 0 个 exe 的 MSI 却一路绿灯。"""
    files = []
    for src_dir_fn, sub, only, recursive in SOURCES:
        src_dir = src_dir_fn()
        if not src_dir.exists():
            sys.exit(f"错误：源目录不存在 {src_dir}（profile={PROFILE}）。请先构建对应组件。")
        if recursive:
            candidates = sorted(p for p in src_dir.rglob("*") if p.is_file())
            pairs = [(p, "/".join(filter(None, [sub, p.relative_to(src_dir).as_posix()]))) for p in candidates]
        else:
            names = only if only is not None else sorted(p.name for p in src_dir.iterdir() if p.is_file())
            pairs = [(src_dir / n, "/".join(filter(None, [sub, n]))) for n in names]
        for src, rel in pairs:
            if not src.is_file():
                sys.exit(f"错误：文件不存在 {src}（明确列出的产物不能跳过）。")
            files.append((src, rel, sub))
    # VC++ 运行库（可选）：存在则打进根目录，供 deskflow-core 动态加载
    if VC_REDIST.is_dir():
        for p in sorted(VC_REDIST.glob("*.dll")):
            files.append((p, p.name, ""))
    return files


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def main():
    global PROFILE
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(ROOT / "installer" / "LongrelFiles.wxs"))
    ap.add_argument("--profile", choices=["debug", "release"], default="release")
    args = ap.parse_args()
    PROFILE = args.profile

    files = collect()
    groups = {}
    for src, rel, sub in files:
        groups.setdefault(sub, []).append((src, rel))

    lines = [
        '<?xml version="1.0" encoding="UTF-8"?>',
        "<!-- 由 installer/generate_wxs.py 自动生成，请勿手改。 -->",
        '<Wix xmlns="http://wixtoolset.org/schemas/v4/wxs">',
        "  <Fragment>",
        "    <ComponentGroup Id=\"LongrelFiles\">",
        f'      <Component Id="c_root_marker" Directory="INSTALLFOLDER" Guid="{stable_guid("__root__")}">',
        '        <RegistryValue Root="HKLM" Key="SOFTWARE\\Longrel" Name="InstallDir" Type="string" Value="[INSTALLFOLDER]" KeyPath="yes" />',
        "      </Component>",
    ]
    for sub in sorted(groups):
        for src, rel in groups[sub]:
            wid = wix_id(rel)
            guid = stable_guid(rel)
            comp_dir = dir_id(sub) if sub else "INSTALLFOLDER"
            lines.append(f'      <Component Id="{wid}" Directory="{comp_dir}" Guid="{guid}">')
            lines.append(f'        <File Id="file_{wid}" Source="{esc(str(src))}" KeyPath="yes" />')
            lines.append("      </Component>")
    lines += [
        "    </ComponentGroup>",
        # WiX 要求 Directory 树独立于 ComponentGroup，用 DirectoryRef 引用 INSTALLFOLDER
    ]
    subs = sorted(s for s in groups if s)
    if subs:
        lines.append('    <DirectoryRef Id="INSTALLFOLDER">')
        for sub in subs:
            lines.append(f'      <Directory Id="{dir_id(sub)}" Name="{esc(sub)}" />')
        lines.append("    </DirectoryRef>")
    lines += [
        "  </Fragment>",
        "</Wix>",
        "",
    ]
    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_text("\n".join(lines), encoding="utf-8")
    print(f"生成 {out}：{len(files)} 个文件，{len(groups)} 个目录组")


if __name__ == "__main__":
    main()
