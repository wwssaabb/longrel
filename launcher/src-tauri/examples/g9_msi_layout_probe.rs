//! G9 现场验证：模拟 MSI 安装布局，打印 RustDesk 路径解析结果。
//! 用临时目录伪造 RustDesk 系统安装，跑完自动清理，不碰真实系统。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::AppConfig;
use kvm_launcher::orchestrator::{
    build_launch_plan_with_rustdesk, collect_rustdesk_locations, resolve_rustdesk_path, Component,
};
use std::path::PathBuf;

fn main() {
    let root = std::env::temp_dir().join(format!("longrel-g9-probe-{}", std::process::id()));
    let install_dir = root.join("Program Files").join("Longrel");
    let system_dir = root.join("Program Files").join("RustDesk");
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&install_dir).unwrap();
    // MSI 布局：安装根目录只有 Longrel 自己的组件，没有 rustdesk.exe
    std::fs::write(install_dir.join("kvm-launcher.exe"), b"fake").unwrap();
    // Burn 静默安装后的 RustDesk 系统位置（现场用假文件模拟）
    std::fs::create_dir_all(&system_dir).unwrap();
    let system_exe = system_dir.join("rustdesk.exe");
    std::fs::write(&system_exe, b"fake").unwrap();

    println!(
        "[1] MSI 安装根目录（无 rustdesk.exe）: {}",
        install_dir.display()
    );
    let mut locations: Vec<PathBuf> = collect_rustdesk_locations();
    println!(
        "[2] 真实系统候选目录（环境变量 + 注册表查询；reg.exe 被沙箱拦截时优雅降级）: {:?}",
        locations
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
    );

    let mut resolved = resolve_rustdesk_path(&install_dir, &locations);
    let found_real_install = resolved.is_file();
    if !found_real_install {
        // 本机未装 RustDesk：注入假的系统安装位置模拟 MSI 场景
        locations.push(system_dir.clone());
        resolved = resolve_rustdesk_path(&install_dir, &locations);
    }
    println!(
        "[3] 解析结果: {}（{}）",
        resolved.display(),
        if found_real_install {
            "本机真实安装"
        } else {
            "模拟安装"
        }
    );

    let mut config = AppConfig::default();
    config.role = "controlled".into();
    let plan = build_launch_plan_with_rustdesk(&config, install_dir.clone(), resolved);
    let spec = plan
        .processes
        .iter()
        .find(|p| p.component == Component::Rustdesk)
        .unwrap();
    println!("[4] 启动计划中的 rustdesk.exe: {}", spec.program.display());

    if found_real_install {
        assert_ne!(spec.program, install_dir.join("rustdesk.exe"));
    } else {
        assert_eq!(spec.program, system_exe);
    }
    assert!(!plan.warnings.iter().any(|w| w.contains("未找到 RustDesk")));
    println!("[✓] MSI 路径不一致修复验证通过");

    let _ = std::fs::remove_dir_all(&root);
}
