#!/usr/bin/env python3
"""G4: 扫描组件产物，生成 WiX 文件清单片段（LongrelFiles.wxs）。

稳定 GUID 用 UUID5 从相对路径派生——同一路径永远同一 GUID，
增量升级 MSI 时组件身份不变，避免重复安装。

布局必须与 G3 orchestrator.rs 的 install_dir 一致：三个 exe 都在 INSTALLFOLDER 根目录。
Tauri 前端已编译进 kvm-launcher.exe，无需单独安装 ui 文件。

用法：python installer/generate_wxs.py [--out installer/LongrelFiles.wxs]
"""
import argparse
import hashlib
import os
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
NS = uuid.UUID("6f4a1c2e-9b7d-4e83-a5f0-2d8c6e1b4a90")  # 固定命名空间，保证 GUID 稳定

# (源目录, MSI 目标子路径(用 / 分隔), 只包含的文件名列表；None = 全部文件)
SOURCES = [
    (ROOT / "target" / "debug", "", ["kvm-launcher.exe"]),
    (ROOT / "bridge" / "target" / "debug", "", ["kvm-bridge.exe"]),
    # deskflow-core.exe + Qt6 DLL 放根目录（Windows DLL 从 exe 同目录搜索）
    (ROOT / "vendor" / "deskflow" / "build" / "bin", "",
     ["deskflow-core.exe", "Qt6Core.dll", "Qt6Gui.dll", "Qt6Network.dll",
      "Qt6Svg.dll", "Qt6Widgets.dll", "dxcompiler.dll", "dxil.dll"]),
    # Qt 平台插件：qwindows.dll 必需（deskflow-core 是 Qt GUI 程序）
    (ROOT / "vendor" / "deskflow" / "build" / "bin" / "plugins" / "platforms", "platforms", None),
    (ROOT / "vendor" / "deskflow" / "build" / "bin" / "plugins" / "styles", "styles", None),
    (ROOT / "build-deps" / "vm", "vendor", ["rustdesk-1.5.3-x86_64.exe"]),
    (ROOT / "installer" / "third-party-notices", "licenses", None),
]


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
    files = []
    for src_dir, sub, only in SOURCES:
        if not src_dir.exists():
            print(f"WARN: 源目录不存在，跳过 {src_dir}")
            continue
        names = only if only is not None else sorted(p.name for p in src_dir.iterdir() if p.is_file())
        for name in names:
            src = src_dir / name
            if not src.exists():
                print(f"WARN: 文件不存在，跳过 {src}")
                continue
            rel = "/".join(filter(None, [sub, name]))
            files.append((src, rel, sub))
    return files


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;").replace(">", "&gt;").replace('"', "&quot;")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(ROOT / "installer" / "LongrelFiles.wxs"))
    args = ap.parse_args()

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
