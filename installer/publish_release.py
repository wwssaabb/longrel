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
  # 2) 生成清单 + 签名（默认 dry-run；签名需 minisign CLI 与私钥环境变量）：
  MINISIGN_SECRET_KEY='untrusted...' python installer/publish_release.py --version 0.2.0 --tag v0.2.0
  # 3) 确认无误后上传（需要 GITHUB_TOKEN 环境变量）：
  GITHUB_TOKEN='ghp_...' python installer/publish_release.py --version 0.2.0 --tag v0.2.0 --upload
  #    --upload 时缺 MINISIGN_SECRET_KEY 会直接拒绝（未签名上传 = 客户端全部拒绝更新）
"""
import argparse
import hashlib
import json
import os
import sys
import time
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


def build_manifest(version: str, out: Path | None = None) -> dict:
    manifest = json.loads(TEMPLATE.read_text(encoding="utf-8"))
    manifest["release"] = version
    manifest["schema_version"] = 1
    out = out or ROOT / "installer" / "out"

    comps = manifest["components"]
    for name in ("launcher", "bridge", "handoff"):
        if name in comps:
            comps[name]["version"] = version

    # launcher 资产名以实际存在的产物为准（兼容 Longrel.msi 遗留命名）。
    if "launcher" in comps:
        for name in (f"Longrel_{version}_x64.msi.zip", f"Longrel_{version}_x64.msi", "Longrel.msi"):
            if (out / name).is_file():
                comps["launcher"]["asset"] = name
                break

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
                content_type: str = "application/json", allow_404: bool = False,
                timeout: int = 60):
    headers = {
        "Accept": "application/vnd.github+json",
        "Authorization": f"Bearer {token}",
        "X-GitHub-Api-Version": "2022-11-28",
        "User-Agent": "longrel-publish",
        "Content-Type": content_type,
    }
    data = binary if binary is not None else (json.dumps(payload).encode() if payload is not None else None)
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    retry_delays = [0, 2, 5, 10]
    last_err = None
    for attempt, delay in enumerate(retry_delays):
        if delay:
            print(f"  网络重试 {attempt}/{len(retry_delays) - 1}：{delay}s 后重试 {method} {url.rsplit('/', 1)[-1]}", flush=True)
            time.sleep(delay)
        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                body = resp.read().decode("utf-8", errors="replace")
                return resp.status, json.loads(body) if body else {}
        except urllib.error.HTTPError as e:
            if e.code == 404 and allow_404:
                return 404, {}
            body = e.read().decode("utf-8", errors="replace")
            raise SystemExit(f"GitHub API 失败 {method} {url}: HTTP {e.code}\n{body[:500]}")
        except (urllib.error.URLError, TimeoutError, OSError) as e:
            last_err = e
    raise SystemExit(
        f"网络错误（已重试 {len(retry_delays) - 1} 次）{method} {url}: {last_err}\n"
        "  国内网络访问 GitHub 偶发 SSL 握手失败，建议：换网络/开代理，或稍后重试。\n"
        "  大文件超时可设 LONGREL_UPLOAD_TIMEOUT 增大（秒）；脚本幂等，不会重复创建 release。"
    )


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
        size = path.stat().st_size
        upload_timeout = int(os.environ.get("LONGREL_UPLOAD_TIMEOUT", "600"))
        print(f"  上传：{name}（{size} 字节，超时 {upload_timeout}s）", flush=True)
        api_request(
            "POST", f"{upload_url}?name={name}", token,
            binary=path.read_bytes(), content_type="application/octet-stream",
            timeout=upload_timeout,
        )


def collect_assets(version: str, out: Path, manifest_path: Path) -> list[Path]:
    """收集实际存在的资产，兼容遗留命名（Longrel.msi/.sig）与版本化命名。"""
    assets = [manifest_path]
    # P0-1 配套：组件清单签名（若已签）必须随清单一起上传，否则客户端验签失败。
    sig_path = manifest_path.with_name(manifest_path.name + ".sig")
    if sig_path.is_file() and sig_path not in assets:
        assets.append(sig_path)
    candidates = [
        f"Longrel_{version}_x64.msi",
        f"Longrel_{version}_x64.msi.zip",
        f"Longrel_{version}_x64.msi.zip.sig",
        "Longrel.msi",
        "Longrel.sig",
        "latest.json",
    ]
    for name in candidates:
        path = out / name
        if path.is_file() and path not in assets:
            assets.append(path)
    for _, (src, _) in ASSET_SOURCES.items():
        if src.is_file() and src not in assets:
            assets.append(src)
    return assets


def verify_release_assets(manifest: dict, assets: list[Path], out: Path):
    """fail-closed：latest.json 指向的文件必须真的上传；签名与清单 asset 必须一致。"""
    names = {p.name for p in assets}
    latest = out / "latest.json"
    if not latest.is_file():
        raise SystemExit("错误：缺少 latest.json；请先本地运行 examples/sign_update.rs 签名")
    try:
        update = json.loads(latest.read_text(encoding="utf-8"))
    except json.JSONDecodeError as e:
        raise SystemExit(f"错误：latest.json 不是合法 JSON：{e}")
    platforms = update.get("platforms", {})
    if not platforms:
        raise SystemExit("错误：latest.json 没有任何平台资产")
    for target, entry in platforms.items():
        url = entry.get("url", "")
        filename = url.rsplit("/", 1)[-1] if url else ""
        if filename not in names:
            raise SystemExit(
                f"错误：latest.json[{target}] 指向 {filename or '(空)'}，但资产清单里没有该文件；"
                "更新端会 404。请检查产物命名与 --version。"
            )
        signature = entry.get("signature", "")
        if "untrusted comment:" not in signature or "trusted comment:" not in signature:
            raise SystemExit(f"错误：latest.json[{target}] 的签名格式不正确")
    for name, entry in manifest.get("components", {}).items():
        asset = entry.get("asset")
        if asset and asset not in names:
            raise SystemExit(f"错误：清单声明 {name} 的资产 {asset}，但资产清单里没有该文件")
    embedded = [e.get("signature", "") for e in platforms.values()]
    for sig in (p for p in assets if p.suffix == ".sig"):
        if embedded and sig.read_text(encoding="utf-8") not in embedded:
            raise SystemExit(f"错误：{sig.name} 与 latest.json 中的签名不一致，拒绝上传")
    print("  资产自检通过：latest.json 指向的文件都在清单中，签名一致")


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
    manifest = build_manifest(args.version, out)
    problems = check_manifest(manifest)
    if problems:
        print("清单校验失败：")
        for p in problems:
            print("  -", p)
        raise SystemExit(1)
    manifest_path = out / "component-manifest.json"
    manifest_path.write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    print(f"  已写入 {manifest_path}（占位符检查通过）")

    # P0-1 配套：签组件清单。私钥从 MINISIGN_SECRET_KEY 环境变量取，不入库。
    # 未签名就上传 = 客户端全部 fail-closed 拒绝更新；本地调试可 --manifest-only 跳过。
    sig_path = manifest_path.with_name(manifest_path.name + ".sig")
    secret_key = os.environ.get("MINISIGN_SECRET_KEY")
    if secret_key:
        import subprocess
        res = subprocess.run(
            ["minisign", "-S", "-m", str(manifest_path),
             "-s", secret_key, "-x", str(sig_path)],
            capture_output=True, text=True,
        )
        if res.returncode != 0 or not sig_path.is_file():
            raise SystemExit(f"错误：组件清单签名失败：{res.stderr.strip() or res.stdout.strip()}")
        print(f"  已签名 {sig_path.name}（私钥来自 MINISIGN_SECRET_KEY 环境变量，不入库）")
    else:
        if args.upload:
            raise SystemExit(
                "错误：--upload 需要 MINISIGN_SECRET_KEY 环境变量签组件清单；"
                "未签名上传会导致所有客户端拒绝更新（fail-closed）。"
            )
        print("警告：未设置 MINISIGN_SECRET_KEY，跳过签名（本地 dry-run 可接受）。")

    if args.manifest_only:
        print("仅生成清单，跳过资产收集与上传。")
        return

    # 上传资产：兼容遗留命名与版本化命名，并做 fail-closed 自检
    assets = collect_assets(args.version, out, manifest_path)
    verify_release_assets(manifest, assets, out)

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
