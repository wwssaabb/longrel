# Longrel 发版合规核对清单（每次分发/更新必做）

RustDesk（AGPL-3.0）与 Deskflow（GPL-2.0 + OpenSSL Exception）都是 copyleft 组件。
**每次**打 MSI、更新包、组件资产包，都要逐项核对下表，勾满才可上传分发渠道。
任一未勾选 → 停止发版。本清单随包安装到 `[INSTALLFOLDER]licenses\`，
运行启动器的「合规自检」按钮会检查 `REQUIRED_NOTICES` 文件是否齐全。

## 1. 随包文件（必须存在于本目录）

- [ ] `README.md` — 第三方组件声明总表，组件版本与改动点与实际一致
- [ ] `RustDesk-AGPL-3.0.txt` — AGPL-3.0 许可证全文
- [ ] `Deskflow-GPL-2.0.txt` — GPL-2.0 许可证全文
- [ ] `Deskflow-OpenSSL-Exception.txt` — OpenSSL 例外条款全文
- [ ] `Longrel-MIT.txt` — 自研组件许可（并存证 MIT 允许与 GPL 组件一起分发）
- [ ] `CHECKLIST.md` — 本清单

核对：`installer/generate_wxs.py` 的 `SOURCES` 含 `installer/third-party-notices → licenses`，
生成的 `LongrelFiles.wxs` 里能找到上述每个文件；MSI 解压后 `[INSTALLFOLDER]licenses\` 非空。

## 2. 源码获取方式（GPL 要求「对应完整源码」可获取）

- [ ] RustDesk：README 写明上游 URL + tag `1.5.3` + 精确 commit `95cca3f661f635b3cc85c04935fe8d96d8f432ef`（已用 `git ls-remote --tags` 核对）；本包用的是**官方未修改二进制**
- [ ] Deskflow：README 写明上游 URL + 基线 tag `v1.27.0`（`90376dfaba2c28dd61c5d4453ae5641c6edec5a3`）+ 实际编译 commit `554230c8fd885af8b54f1ba54bbce61f4be2f5c0`（见 `vendor/deskflow/COMMIT`，已用 GitHub API 核对：该 commit 是 v1.27.0 之后的 master 提交，非 tag 本身——如实写，不要冒充 tag）
- [ ] Deskflow patch：改动点、`vendor/deskflow/patches/handoff_hook.patch` 路径、影响文件 `InputFilter.cpp` 已声明
- [ ] `component-manifest.json` 里 Deskflow 条目的 `source.patch` 指向上述 patch，`commit` 是精确 hash
- [ ] 修改版 Deskflow 源码可通过 README 给出的仓库 URL + commit 下载到（本地起一次 `git clone <url> && git checkout <commit>` 验证）

> 只给「项目主页」不算合规：必须给出与二进制一一对应的源码版本，修改过的要给出 patch。

## 3. 分发渠道可见性

- [ ] GitHub Releases 的下载页能直接看到许可证与源码说明（不能在仓库深处找不到）
- [ ] 自建站点（如有）的下载页同样提供上述声明的链接
- [ ] 自述文件/README 里注明第三方组件的许可与获取方式
- [ ] 每个更新包（启动器 MSI、Deskflow 重编 exe、组件资产）都随附或随发布页提供上述声明

## 4. 组件版本与哈希（G8 协同更新）

- [ ] `component-manifest.json` 的 `release` 与启动器版本一致
- [ ] RustDesk 条目版本 = 锁定值 `1.5.3`；若非此值，必须先重跑 C15 直连验证并更新锁定常量
- [ ] Deskflow 条目 `sha256` 是本次重编产物的实际哈希（`sha256sum deskflow-core.exe` 核对）
- [ ] bridge/handoff 条目版本与 workspace 版本一致
- [ ] 所有资产已上传到清单 `asset` 字段指向的位置，且能被校验通过

## 5. 构建流水线留痕

- [ ] 保留本次 Deskflow 重编产物及其 SHA-256（供下一次更新校验与回滚）
- [ ] 保留 RustDesk 官方安装包副本（1.5.3）与来源 URL
- [ ] 记录本次发版的 commit hash（写进 README / manifest），保证二进制可追溯

## 6. 发版流程（脚本化，幂等）

```bash
# 0) 前置：确认精确 commit 与实际产物哈希一致（本清单 §2/§4 已填，脚本会覆盖哈希）
#    RustDesk: 95cca3f661f635b3cc85c04935fe8d96d8f432ef (tag 1.5.3)
#    Deskflow: 554230c8fd885af8b54f1ba54bbce61f4be2f5c0 (vendor/deskflow/COMMIT)

# 1) 本地签名（G7，私钥在仓库外，密码只从环境变量读）：
LONGREL_SIGNING_PASSWORD='...' cargo run -p kvm-launcher --example sign_update -- \
  --version 0.2.0 --zip installer/out/Longrel_0.2.0_x64.msi.zip \
  --base-url https://github.com/wwssaabb/longrel/releases/download/v0.2.0 \
  --key C:/Users/<you>/.longrel-signing/longrel.key --out installer/out/latest.json

# 2) 生成 component-manifest.json（填实际哈希、校验无占位符；默认 dry-run 不联网）：
python installer/publish_release.py --version 0.2.0 --tag v0.2.0

# 3) 打 tag 并 push（release 依赖远端 tag 存在）：
git tag v0.2.0 && git push origin v0.2.0

# 4) 确认 dry-run 输出无误后上传（GITHUB_TOKEN 只从环境变量读，不入库）：
GITHUB_TOKEN='ghp_...' python installer/publish_release.py --version 0.2.0 --tag v0.2.0 --upload
```

脚本行为：复用已存在的 release；同名 asset 先删再传；`--manifest-only` 只生成清单；
任何占位符（PLACEHOLDER/FILL_ACTUAL/TBD）或产物缺失即 fail-closed 停止。
脚本自动收集 `installer/out/` 下实际存在的 MSI / `.sig`（兼容 `Longrel.msi` 遗留命名与
`Longrel_<ver>_x64.msi[.zip]` 版本化命名），并 fail-closed 校验 `latest.json` 指向的文件
确实在上传清单中、`.sig` 与清单内签名一致，避免发出指向 404 的更新包。

## 7. 自检命令

```bash
# 1) 启动器内：设置页 → 合规自检（kvm_gpl_check），返回空数组才通过
# 2) 组件清单哈希核对（CI，资产在 staging 目录时）：
python - <<'PY'
import hashlib, json, pathlib
m = json.loads(pathlib.Path('installer/out/component-manifest.json').read_text(encoding='utf-8'))
for name, e in m['components'].items():
    h = e.get('sha256')
    if not h:
        print(f'{name}: 无 sha256（RustDesk/handoff 可无，Deskflow/bridge 必须有）')
        continue
    p = pathlib.Path('staging') / e['asset']
    actual = hashlib.sha256(p.read_bytes()).hexdigest()
    print(f'{name}: {"OK" if actual == h else "哈希不匹配"}')
PY
```

完成核对后，在此记录本次发版信息（每次追加一行，不覆盖历史）：

| 日期 | 发版版本 | Deskflow commit | 核对人 |
|---|---|---|---|
| 2026-12-06 | 0.2.0（发布流程就绪，未实际上传） | `554230c8fd885af8b54f1ba54bbce61f4be2f5c0` | - |

> 当前状态：精确 commit 已核对填入；`publish_release.py` 的 `--manifest-only` 与 dry-run
> 已验证通过（生成清单零占位符）。**尚未实际上传**：本机无 `GITHUB_TOKEN`、远端无 release/tag，
> `kvm_gpl_check` 的真机验证与 Releases 上传待有凭证的环境执行。
