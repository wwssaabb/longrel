//! G8 多组件协同更新命令（从 main.rs 拆出，P2-26，纯搬移）。

use crate::*;

// ───────────────────────────── G8 多组件协同更新 ─────────────────────────────

/// G8：加载组件版本清单；文件缺失时返回 None（不伪造版本）。
pub(crate) fn load_component_manifest() -> Option<ComponentManifest> {
    let path = kvm_launcher::component_manifest_path();
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|text| parse_manifest(&text).ok())
}

/// G8：安装目录（三个被管理 exe 的父目录）。
pub(crate) fn install_dir() -> std::path::PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .unwrap_or_else(|| std::path::PathBuf::from("."))
}

/// G8：组件名 → 真实 exe 路径。RustDesk 走 G9 系统路径解析 +
/// 用户自定义安装路径（config.rustdesk_path）。
pub(crate) fn component_exe_path(component: &str) -> Option<std::path::PathBuf> {
    let root = install_dir();
    // P1-18 配套：用户自定义 RustDesk 路径优先（安装到任意盘符/目录）。
    let config = load_config(&config_path());
    match component {
        COMPONENT_LAUNCHER => Some(root.join("kvm-launcher.exe")),
        COMPONENT_BRIDGE => Some(root.join("kvm-bridge.exe")),
        COMPONENT_DESKFLOW => Some(root.join("deskflow-core.exe")),
        COMPONENT_RUSTDESK => Some(resolve_rustdesk_path_with_config(
            &config,
            &root,
            &collect_rustdesk_locations(),
        )),
        _ => None,
    }
}

/// G8：更新计划回显（含冲突与合规自检，前端据此提示）。
#[derive(Debug, Serialize)]
pub(crate) struct ComponentPlanView {
    manifest: Option<ComponentManifest>,
    current_versions: std::collections::BTreeMap<String, String>,
    plan: UpdatePlan,
    conflicts: Vec<RustdeskConflict>,
    compliance_problems: Vec<String>,
    notices_dir: String,
}

/// G8：预览组件协同更新计划。只读，不改进程不写文件。
#[tauri::command]
pub(crate) fn kvm_component_plan(c15_verified: bool) -> ComponentPlanView {
    let config = load_config(&config_path());
    let current = current_versions(&config);
    let manifest = load_component_manifest();
    let plan = manifest
        .as_ref()
        .map(|m| build_update_plan(&current, m, c15_verified))
        .unwrap_or_else(|| UpdatePlan {
            actions: vec![],
            skipped: vec![],
            warnings: vec!["未找到组件版本清单 component-manifest.json，无法 checks 更新".into()],
            blockers: vec![],
            ready: false,
        });
    let candidates = collect_rustdesk_locations();
    let managed = component_exe_path(COMPONENT_RUSTDESK)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .into_iter()
        .collect::<Vec<_>>();
    let conflicts = detect_unmanaged_rustdesk(&candidates, &managed);
    let mut compliance = Vec::new();
    match missing_notices(&notices_dir()) {
        Ok(missing) => {
            for name in missing {
                compliance.push(format!("缺少 GPL 声明文件：{}", name));
            }
        }
        Err(e) => compliance.push(format!("GPL 声明目录检查失败：{}", e)),
    }
    if let Some(m) = &manifest {
        compliance.extend(missing_source_info(m));
    }
    ComponentPlanView {
        manifest,
        current_versions: current,
        plan,
        conflicts,
        compliance_problems: compliance,
        notices_dir: notices_dir().to_string_lossy().into_owned(),
    }
}

/// G8：执行结果回显。
#[derive(Debug, Serialize)]
pub(crate) struct ComponentApplyResult {
    applied: Vec<String>,
    config_backup: Option<String>,
    restarted: bool,
}

/// G8 扩展：自动拉取清单的结果回显。
#[derive(Debug, Serialize)]
pub(crate) struct ManifestFetchResult {
    /// 是否实际写入了新清单。
    updated: bool,
    /// 线上/本地清单的 release 版本。
    remote_release: String,
    local_release: Option<String>,
    /// 跳过或失败原因（无变化时说明为何不覆盖）。
    reason: String,
}

/// G8 扩展：从 GitHub Releases 拉取 component-manifest.json，校验+防降级后原子落盘。
/// 返回 Err 时不修改本地清单（fail-closed）。
pub(crate) async fn fetch_manifest_core(
    force: bool,
    pubkey: &str,
) -> Result<ManifestFetchResult, String> {
    let client = reqwest::Client::builder()
        .user_agent("longrel-updater")
        .timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败：{}", e))?;

    let url = manifest_url();
    let sig_url = format!("{}.sig", url);
    // 国内网络访问 GitHub 偶发 SSL 握手失败，重试 4 次（与组件下载/发布脚本一致）。
    // 清单与签名必须成对拉取：缺签名一律 fail-closed，绝不退化成无验签解析。
    let mut last_err = String::new();
    let mut text = None;
    let mut signature = None;
    for attempt in 0..4 {
        if attempt > 0 {
            let delay = [0u64, 2, 5, 10][attempt];
            tokio::time::sleep(Duration::from_secs(delay)).await;
        }
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(body) => {
                    // 签名文件与清单成对拉取；失败也重试，不带着半套数据继续。
                    match client.get(&sig_url).send().await {
                        Ok(sig_resp) if sig_resp.status().is_success() => {
                            match sig_resp.text().await {
                                Ok(sig_body) => {
                                    text = Some(body);
                                    signature = Some(sig_body);
                                    break;
                                }
                                Err(e) => last_err = format!("读取清单签名失败：{}", e),
                            }
                        }
                        Ok(sig_resp) => {
                            last_err = format!(
                                "拉取清单签名 {} 返回 HTTP {}，拒绝无验签更新",
                                sig_url,
                                sig_resp.status().as_u16()
                            );
                        }
                        Err(e) => last_err = format!("拉取清单签名失败：{}", e),
                    }
                }
                Err(e) => last_err = format!("读取清单响应体失败：{}", e),
            },
            Ok(resp) => {
                return Err(format!(
                    "拉取清单 {} 返回 HTTP {}，拒绝更新",
                    url,
                    resp.status().as_u16()
                ))
            }
            Err(e) => last_err = e.to_string(),
        }
    }
    let signature = signature
        .ok_or_else(|| format!("拉取清单签名 {} 失败（已重试 3 次）：{}", sig_url, last_err))?;
    let text = text.ok_or_else(|| format!("拉取清单 {} 失败（已重试 3 次）：{}", url, last_err))?;

    // P0-1：先验签再解析，签名覆盖清单原始字节，失败一律不落盘。
    let remote = validate_manifest_signed(&text, &signature, pubkey)?;
    let local = load_component_manifest();
    let must_replace = should_replace(local.as_ref(), &remote, force)?;
    let local_release = local.as_ref().map(|m| m.release.clone());

    if must_replace {
        save_manifest_atomic(&kvm_launcher::component_manifest_path(), &text)?;
    }

    Ok(ManifestFetchResult {
        updated: must_replace,
        remote_release: remote.release.clone(),
        local_release,
        reason: if must_replace {
            "已更新本地清单".to_string()
        } else {
            "本地清单已是最新，未覆盖（手动刷新可传 force=true）".to_string()
        },
    })
}

/// G8 扩展：前端「刷新清单」按钮触发。force=true 允许同版本强制刷新。
#[tauri::command(async)]
pub(crate) async fn kvm_component_fetch_manifest(
    app: tauri::AppHandle,
    force: Option<bool>,
) -> Result<ManifestFetchResult, String> {
    let pubkey = updater_pubkey(&app)?;
    fetch_manifest_core(force.unwrap_or(false), &pubkey).await
}

/// G8 扩展：启动时后台自动拉一次清单。失败只记日志，不阻塞启动。
/// 必须在 Tauri runtime 初始化后调用（.setup 内），用 tauri::async_runtime::spawn。
pub(crate) fn spawn_manifest_fetch(state: LauncherState, pubkey: String) {
    tauri::async_runtime::spawn(async move {
        let result = fetch_manifest_core(false, &pubkey).await;
        if let Ok(guard) = state.runtime.lock() {
            match result {
                Ok(r) => {
                    let _ = guard.logger.log(
                        Level::Info,
                        "manifest-fetch",
                        &format!(
                            "自动拉取清单：updated={}, remote={}, 本地={:?}",
                            r.updated, r.remote_release, r.local_release
                        ),
                    );
                }
                Err(e) => {
                    let _ = guard.logger.log(
                        Level::Warn,
                        "manifest-fetch",
                        &format!("自动拉取清单失败（不影响启动）：{}", e),
                    );
                }
            }
        }
    });
}

/// G8 下载：单个资产的下载结果。
#[derive(Debug, Serialize)]
pub(crate) struct DownloadedAsset {
    component: String,
    asset: String,
    sha256: String,
    bytes: usize,
}

/// G8 下载：整体结果。
#[derive(Debug, Serialize)]
pub(crate) struct ComponentDownloadResult {
    downloaded: Vec<DownloadedAsset>,
    skipped: Vec<String>,
    staging_dir: String,
}

/// G8 下载：从 manifest.release 推导 release 资产 base URL。
/// 与 publish_release.py 的 tag 命名保持一致（v<version>）。
pub(crate) fn release_asset_base_url(release: &str) -> Result<String, String> {
    if release.trim().is_empty() {
        return Err("组件清单缺少 release，无法推导下载地址".to_string());
    }
    Ok(format!(
        "https://github.com/wwssaabb/longrel/releases/download/v{}",
        release.trim_start_matches('v')
    ))
}

/// G8 下载：从 GitHub Releases 拉取组件资产到 staging，逐个 SHA-256 校验后落盘。
/// fail-closed：清单缺失、URL 不合法、哈希不符、网络失败都返回 Err，不污染 staging。
#[tauri::command(async)]
pub(crate) async fn kvm_component_download(
    base_url: Option<String>,
) -> Result<ComponentDownloadResult, String> {
    use kvm_launcher::component_download::{
        build_download_plan, save_downloaded_asset, sha256_bytes,
    };

    let manifest = load_component_manifest().ok_or_else(|| {
        "未找到组件版本清单 component-manifest.json，拒绝下载（fail-closed）".to_string()
    })?;
    let base =
        base_url.unwrap_or_else(|| release_asset_base_url(&manifest.release).unwrap_or_default());
    let staging = kvm_launcher::component_staging_dir();
    let tasks = build_download_plan(&manifest, &base, &staging)?;

    let skipped = manifest
        .components
        .keys()
        .filter(|name| !tasks.iter().any(|t| &t.component == *name))
        .cloned()
        .collect::<Vec<_>>();

    let client = reqwest::Client::builder()
        .user_agent("longrel-updater")
        .timeout(std::time::Duration::from_secs(600))
        .build()
        .map_err(|e| format!("创建 HTTP 客户端失败：{}", e))?;

    let mut downloaded = Vec::new();
    for task in &tasks {
        // 国内网络访问 GitHub 偶发 SSL 握手失败，重试 4 次（与 publish_release.py 一致）。
        let mut last_err = String::new();
        let mut data = None;
        for attempt in 0..4 {
            if attempt > 0 {
                let delay = [0u64, 2, 5, 10][attempt];
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
            match client.get(&task.url).send().await {
                Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                    Ok(bytes) => {
                        data = Some(bytes);
                        break;
                    }
                    Err(e) => last_err = format!("读取响应体失败：{}", e),
                },
                Ok(resp) => {
                    return Err(format!(
                        "下载 {} 返回 HTTP {}，拒绝更新",
                        task.url,
                        resp.status().as_u16()
                    ))
                }
                Err(e) => last_err = e.to_string(),
            }
        }
        let data =
            data.ok_or_else(|| format!("下载 {} 失败（已重试 3 次）：{}", task.url, last_err))?;
        save_downloaded_asset(task, &data)?;
        downloaded.push(DownloadedAsset {
            component: task.component.clone(),
            asset: task.asset.clone(),
            sha256: sha256_bytes(&data),
            bytes: data.len(),
        });
    }

    Ok(ComponentDownloadResult {
        downloaded,
        skipped,
        staging_dir: staging.to_string_lossy().to_string(),
    })
}

/// G8：执行协同更新。流程：校验 → 停进程 → 备份配置 → 校验哈希并替换 →
/// 迁移配置 → 按 G3 顺序重启。任一步失败即回滚（配置 + 已替换二进制 + 重启）。
#[tauri::command]
pub(crate) fn kvm_component_apply(
    c15_verified: bool,
    state: tauri::State<'_, LauncherState>,
) -> Result<ComponentApplyResult, String> {
    let config = load_config(&config_path());
    let current = current_versions(&config);
    let manifest = load_component_manifest().ok_or_else(|| {
        "未找到组件版本清单 component-manifest.json，拒绝更新（fail-closed）".to_string()
    })?;

    // 冲突检测：官方 RustDesk 存在且本轮要动 rustdesk → 拒绝，不静默覆盖。
    let candidates = collect_rustdesk_locations();
    let managed = component_exe_path(COMPONENT_RUSTDESK)
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .into_iter()
        .collect::<Vec<_>>();
    let conflicts = detect_unmanaged_rustdesk(&candidates, &managed);
    let plan = build_update_plan(&current, &manifest, c15_verified);
    if !conflicts.is_empty()
        && plan
            .actions
            .iter()
            .any(|a| a.component == COMPONENT_RUSTDESK)
    {
        return Err(
            "检测到非 Longrel 管理的 RustDesk，拒绝覆盖官方版；请先卸载官方版并重装 Longrel".into(),
        );
    }

    // GPL 合规：声明文件与源码信息不全则拒绝分发更新（硬要求）。
    // 目录不存在也算失败（fail-closed），不能因为自检读不到就放行更新。
    let missing =
        missing_notices(&notices_dir()).map_err(|e| format!("GPL 合规自检无法执行：{}", e))?;
    if !missing.is_empty() {
        return Err(format!(
            "GPL 合规自检未通过，缺少声明文件：{}",
            missing.join("、")
        ));
    }
    let source_problems = missing_source_info(&manifest);
    if !source_problems.is_empty() {
        return Err(format!(
            "GPL 合规自检未通过：{}",
            source_problems.join("；")
        ));
    }

    if !plan.ready {
        return Err(format!("更新计划被阻止：{}", plan.blockers.join("；")));
    }

    let staging = kvm_launcher::component_staging_dir();
    let mut prepared: Vec<(
        String,
        std::path::PathBuf,
        std::path::PathBuf,
        Option<String>,
    )> = Vec::new();
    // preflight：所有资产必须存在，且 hash 与清单一致，否则一个都不替换。
    for action in &plan.actions {
        if action.component == COMPONENT_LAUNCHER {
            continue; // 启动器自身归 G7 plugin-updater，不能热替换正在运行的 exe
        }
        let asset = action
            .asset
            .as_ref()
            .ok_or_else(|| format!("组件 {} 未指定资产文件名", action.component))?;
        let source = staging.join(asset);
        if !source.is_file() {
            return Err(format!(
                "组件 {} 的更新资产未下载：{}（请先放到暂存目录）",
                action.component,
                source.display()
            ));
        }
        if let Some(expected) = &action.sha256 {
            kvm_launcher::component_updater::check_file_hash(&source, expected)?;
        }
        let dest = component_exe_path(&action.component)
            .ok_or_else(|| format!("未知组件 {}，拒绝替换", action.component))?;
        prepared.push((
            action.component.clone(),
            source,
            dest,
            action.sha256.clone(),
        ));
    }

    // P1-18：停进程前先确认每个目标目录可写。RustDesk 默认装在
    // Program Files，launcher 无管理员权限——不停进程直接复制必然
    // Access denied；反过来先停进程再失败会让用户白断一次连接。
    for (name, _source, dest, _hash) in &prepared {
        if let Some(parent) = dest.parent() {
            let probe = parent.join(".longrel-write-probe");
            match std::fs::write(&probe, b"") {
                Ok(()) => {
                    let _ = std::fs::remove_file(&probe);
                }
                Err(e) => {
                    return Err(format!(
                        "组件 {} 的安装目录不可写（{}）：{}。\
                         需要管理员权限运行 launcher，或更换该组件的安装位置",
                        name,
                        parent.display(),
                        e
                    ));
                }
            }
        }
    }

    // 抢占更新标志：watchdog 从此刻起不再重启进程。
    // P0-4：用 RAII guard，任何早退/panic 都自动复位，避免标志永久卡住 watchdog。
    let update_runtime = state.runtime.clone();
    let _update_guard = UpdateGuard::new(move |v: bool| {
        if let Ok(mut rt) = update_runtime.lock() {
            rt.updating = v;
        }
    });
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        rt.supervisor.stop()?;
        rt.plan = None;
    }

    let backup_dir = kvm_launcher::config_backup_dir();
    let unix_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let backup = backup_config(&config_path(), &backup_dir, &manifest.release, unix_secs);

    let mut applied: Vec<String> = Vec::new();
    let result = (|| -> Result<(), String> {
        for (name, source, dest, hash) in &prepared {
            replace_binary(source, dest, hash.as_deref())?;
            applied.push(name.clone());
        }
        // 配置迁移：只更新版本清单与 schema，用户 IP/密码/热键/座位表保留。
        let mut incoming = config.clone();
        for action in &plan.actions {
            incoming
                .components
                .insert(action.component.clone(), action.to.clone());
        }
        incoming.schema_version = manifest.schema_version;
        let migrated = migrate_config(&config, &incoming);
        save_config(&config_path(), &migrated).map_err(|e| format!("迁移配置写入失败：{}", e))?;
        if let Ok(mut cached) = state.config.lock() {
            *cached = migrated;
        }
        Ok(())
    })();

    if let Err(e) = result {
        // 回滚：按已替换列表逐个还原 .old，再还原配置。
        for name in applied.iter().rev() {
            if let Some(dest) = component_exe_path(name) {
                let bak = backup_binary_path(&dest);
                let _ = restore_binary(&bak, &dest);
            }
        }
        if let Ok(backup) = &backup {
            let _ = restore_config(backup, &config_path());
        }
        // 锁异常仍按原逻辑报错；updating 复位交给 _update_guard 的 Drop。
        let _rt = state
            .runtime
            .lock()
            .map_err(|m| format!("{}（回滚后锁异常：{}）", e, m))?;
        return Err(format!("协同更新失败，已回滚：{}", e));
    }

    // 重启：用迁移后的配置重建计划，按 G3 顺序拉起。
    let new_config = load_config(&config_path());
    let mut new_plan = kvm_plan_from(&new_config);
    let warnings = prepare_runtime_files(&new_config)?;
    new_plan.warnings.extend(warnings);
    let mut restarted = false;
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        match rt.supervisor.start(&new_plan) {
            Ok(()) => {
                rt.plan = Some(new_plan);
                rt.watchdog.reset();
                restarted = true;
                let _ = rt.logger.log(
                    Level::Info,
                    "component-updater",
                    &format!(
                        "协同更新完成，{} 个组件已替换并按 G3 顺序重启",
                        applied.len()
                    ),
                );
            }
            Err(e) => {
                let _ = rt.logger.log(
                    Level::Error,
                    "component-updater",
                    &format!("更新后重启失败：{}", e),
                );
            }
        }
    }

    Ok(ComponentApplyResult {
        applied,
        config_backup: backup.ok().map(|p| p.to_string_lossy().into_owned()),
        restarted,
    })
}

/// G8：从最近一次配置备份回滚（二进制由 replace_binary 保留的 .old 还原）。
#[tauri::command]
pub(crate) fn kvm_component_rollback(
    state: tauri::State<'_, LauncherState>,
) -> Result<String, String> {
    let backups = list_backups(&kvm_launcher::config_backup_dir()).map_err(|e| e.to_string())?;
    let latest = backups
        .first()
        .ok_or_else(|| "没有任何配置备份可回滚".to_string())?;

    // P0-4：RAII guard 保证 prepare_runtime_files 早退/panic 时 updating 也能复位。
    let update_runtime = state.runtime.clone();
    let _update_guard = UpdateGuard::new(move |v: bool| {
        if let Ok(mut rt) = update_runtime.lock() {
            rt.updating = v;
        }
    });
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        rt.supervisor.stop()?;
        rt.plan = None;
    }

    restore_config(latest, &config_path())?;
    for name in [COMPONENT_BRIDGE, COMPONENT_DESKFLOW, COMPONENT_RUSTDESK] {
        if let Some(dest) = component_exe_path(name) {
            let bak = backup_binary_path(&dest);
            if bak.is_file() {
                let _ = restore_binary(&bak, &dest);
            }
        }
    }

    let config = load_config(&config_path());
    let mut plan = kvm_plan_from(&config);
    let warnings = prepare_runtime_files(&config)?;
    plan.warnings.extend(warnings);
    {
        let mut rt = state.runtime.lock().map_err(|e| e.to_string())?;
        let restart_result = rt.supervisor.start(&plan);
        restart_result?;
        rt.plan = Some(plan);
        rt.watchdog.reset();
    } // rt 必须先释放，函数返回时 _update_guard 才能 lock 复位 updating
    Ok(latest.to_string_lossy().into_owned())
}

/// G8：GPL 合规自检（发版前前端可点）。
#[tauri::command]
pub(crate) fn kvm_gpl_check() -> Result<Vec<String>, String> {
    let mut problems = Vec::new();
    let missing = missing_notices(&notices_dir()).map_err(|e| e.to_string())?;
    problems.extend(missing.into_iter().map(|n| format!("缺少声明文件：{}", n)));
    if let Some(m) = load_component_manifest() {
        problems.extend(missing_source_info(&m));
    }
    Ok(problems)
}
