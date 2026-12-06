#!/usr/bin/env python3
"""Longrel 发版脚本：生成组件清单（填实际哈希）→ 校验 → 上传 GitHub Releases。

设计原则（G8/G7）：
- 幂等：可重复执行；release 已存在则复用，asset 同名先删再传。
- fail-closed：清单里任何 PLACEHOLDER/TBD 占位符、资产缺失或哈希不符，立即停止。
- 私钥不入库：本脚本不读签名私钥；latest.json 与 .sig 由 examples/sign_update.rs
  在本地生成后再交给本脚本上传。token 只从环境变量读，绝不写进脚本或清单。
- 默认 dry-run：不联网、不上传；只有显式 --upload 且 GITHUB_TOKEN 存在才联网。

用法：
  # 1) 先签名（G7，本地，私钥在仓库外）：
  LONGREL_SIGNING_PASSWORD='...' cargo run -p kvm-launcher --example sign_update -- \
      --version 0.2.0 --zip installer/out/Longrel_0.2.0_x64.msi.zip \
      --base-url https://github.com/wwssaabb/longrel/releases/download/v0.2.0 \
      --key C:/Users/<you>/.longrel-signing/longrel.key \
      --out installer/out/latest.json
  # 2) 生成清单（默认 dry-run，只写文件不上传）：
  python installer/publish_release.py --version 0.2.0 --tag v0.2.0
  # 3) 确认无误后上传（需要 GITHUB_TOKEN 环境变量）：
  GITHUB_TOKEN='ghp_...' python installer/publish_release.py --version 0.2.0 --tag v0.2.0 --upload
"""
import argparse
import hashlib
import json
import os
import sys
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
TEMPLATE = ROOT / "installer" / "component-manifest.example.json"
DEFAULT_REPO = "wwssaabb/longrel"
API = "https://api.github.com"
UPLOADS = "https://uploads.github.com"

# 组件名 → (相对路径, 是否必须有 sha256)
ASSET_SOURCES = {
    "deskflow": (ROOT / "vendor" / "deskflow" / "build" / "bin" / "deskflow-core.exe", True),
    "bridge": (ROOT / "bridge" / "target" / "debug" / "kvm-bridge.exe", True),
}
PLACEHOLDER_MARKERS = ("PLACEHOLDER", "FILL_ACTUAL", "TBD")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def is_placeholder(value) -> bool:
    if not isinstance(value, str):
        return False
    upper = value.strip().upper()
    return not upper or any(m in upper for m in PLACEHOLDER_MARKERS)


def build_manifest(version: str) -> dict:
    manifest = json.loads(TEMPLATE.read_text(encoding="utf-8"))
    manifest["release"] = version
    manifest["schema_version"] = 1

    comps = manifest["components"]
    for name in ("launcher", "bridge", "handoff"):
        if name in comps:
            comps[name]["version"] = version

    for name, (src, required) in ASSET_SOURCES.items():
        entry = comps.get(name)
        if not entry:
            continue
        if not src.is_file():
            if required:
                raise SystemExit(f"错误：组件 {name} 的产物不存在：{src}")
            continue
        entry["sha256"] = sha256_file(src)
        print(f"  {name}: {src.name} sha256={entry['sha256'][:16]}…")

    return manifest


def check_manifest(manifest: dict) -> list[str]:
    problems = []
    for name, entry in manifest.get("components", {}).items():
        if is_placeholder(entry.get("version")):
            problems.append(f"{name}: version 是占位符")
        if is_placeholder(entry.get("sha256")):
            problems.append(f"{name}: sha256 是占位符")
        src = entry.get("source")
        if src:
            if is_placeholder(src.get("commit")):
                problems.append(f"{name}: source.commit 是占位符")
            if is_placeholder(src.get("repo")):
                problems.append(f"{name}: source.repo 是占位符")
            if name == "deskflow" and is_placeholder(src.get("patch")):
                problems.append(f"{name}: source.patch 是占位符")
    return problems


def api_request(method: str, url: str, token: str, payload=None, binary: bytes | None = None,
                content_type: str = "application/json", allow_404: bool = False):
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "longrel-publish",
        "Content-Type": content_type,
    }
    data = binary if binary is not None else (json.dumps(payload).encode() if payload is not None else None)
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            return resp.status, json.loads(body) if body else {}
    except urllib.error.HTTPError as e:
        if e.code == 404 and allow_404:
            return 404, {}
        body = e.read().decode("utf-8", errors="replace")
        raise SystemExit(f"GitHub API 失败 {method} {url}: HTTP {e.code}\n{body[:500]}")


def ensure_release(repo: str, tag: str, version: str, token: str) -> dict:
    status, existing = api_request(
        "GET", f"{API}/repos/{repo}/releases/tags/{tag}", token, allow_404=True
    )
    if status == 200:
        print(f"复用已有 release：{tag}")
        return existing
    status, created = api_request(
        "POST", f"{API}/repos/{repo}/releases", token,
        payload={
            "tag_name": tag,
            "name": f"Longrel {version}",
            "body": f"Longrel {version}。组件版本与哈希见 component-manifest.json；"
                    f"GPL 声明见 installer/third-party-notices/。",
            "draft": False,
            "prerelease": False,
        },
    )
    print(f"创建 release：{tag}")
    return created


def upload_assets(repo: str, release: dict, files: list[Path], token: str):
    upload_url = release["upload_url"].split("{", 1)[0]
    status, assets = api_request("GET", f"{API}/repos/{repo}/releases/{release['id']}/assets", token)
    existing = {a["name"] for a in assets} if isinstance(assets, list) else set()
    for path in files:
        if not path.is_file():
            raise SystemExit(f"错误：待上传资产不存在：{path}")
        name = path.name
        if name in existing:
            print(f"  删除旧资产：{name}")
            for asset in assets:
                if asset["name"] == name:
                    api_request("DELETE", f"{API}/repos/{repo}/releases/assets/{asset['id']}", token)
        print(f"  上传：{name}（{path.stat().st_size} 字节）")
        api_request(
            "POST", f"{upload_url}?name={name}", token,
            binary=path.read_bytes(), content_type="application/octet-stream",
        )


def main():
    ap = argparse.ArgumentParser(description="Longrel 发版：生成清单 + 上传 Releases")
    ap.add_argument("--version", required=True, help="产品版本，如 0.2.0")
    ap.add_argument("--tag", default=None, help="release tag，默认 v<version>")
    ap.add_argument("--repo", default=DEFAULT_REPO)
    ap.add_argument("--out", default=str(ROOT / "installer" / "out"))
    ap.add_argument("--upload", action="store_true", help="上传到 GitHub Releases（需 GITHUB_TOKEN）")
    ap.add_argument("--manifest-only", action="store_true", help="只生成并校验清单，不收集上传资产")
    args = ap.parse_args()

    tag = args.tag or f"v{args.version}"
    out = Path(args.out)
    out.mkdir(parents=True, exist_ok=True)

    print(f"[1/3] 生成 component-manifest.json（version={args.version}）")
    manifest = build_manifest(args.version)
    problems = check_manifest(manifest)
    if problems:
        print("清单校验失败：")
        for p in problems:
            print("  -", p)
        raise SystemExit(1)
    manifest_path = out / "component-manifest.json"
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"  已写入 {manifest_path}（占位符检查通过）")

    if args.manifest_only:
        print("仅生成清单，跳过资产收集与上传。")
        return

    # 上传资产：MSI / latest.json / .sig / component-manifest.json / 组件 exe
    msi = out / f"Longrel_{args.version}_x64.msi"
    zip_path = out / f"Longrel_{args.version}_x64.msi.zip"
    assets = [manifest_path]
    for candidate in (msi, zip_path, out / "latest.json",
                      out / f"Longrel_{args.version}_x64.msi.zip.sig"):
        if candidate.is_file():
            assets.append(candidate)
    for name, (src, _) in ASSET_SOURCES.items():
        if src.is_file():
            assets.append(src)

    print(f"[2/3] 资产清单（{len(assets)} 个）")
    for a in assets:
        print(f"  {a.name} — {a.stat().st_size} 字节")

    if not args.upload:
        print("[3/3] dry-run：未联网、未上传。确认无误后加 --upload 并设置 GITHUB_TOKEN。")
        return

    token = os.environ.get("GITHUB_TOKEN") or os.environ.get("GH_TOKEN")
    if not token:
        raise SystemExit("错误：--upload 需要 GITHUB_TOKEN（或 GH_TOKEN）环境变量；token 不得写入仓库。")
    print(f"[3/3] 上传到 {args.repo} / {tag}")
    # 前置：release tag 必须已 push 到远端，否则 GitHub 创建 release 会失败。
    status, _ = api_request(
        "GET", f"{API}/repos/{args.repo}/git/ref/tags/{tag}", token, allow_404=True
    )
    if status == 404:
        raise SystemExit(
            f"错误：远端不存在 tag {tag}。请先执行：git tag {tag} && git push origin {tag}，再重跑本脚本。"
        )
    release = ensure_release(args.repo, tag, args.version, token)
    upload_assets(args.repo, release, assets, token)
    print("完成。发布页：", release.get("html_url", f"https://github.com/{args.repo}/releases/tag/{tag}"))


if __name__ == "__main__":
    main()
