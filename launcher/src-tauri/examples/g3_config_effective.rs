//! G3 现场验证："看配置生效没"——用真实 config_path 走一遍配置落盘→加载→编排→启动参数。
//! 运行：`cargo run -p kvm-launcher --example g3_config_effective`
//! 说明：会在 %APPDATA%\Longrel\config.json 写入演示配置，结束后还原原文件（或删除）。

#![allow(clippy::field_reassign_with_default)]

use kvm_launcher::config::{load_config, save_config, AppConfig};
use kvm_launcher::orchestrator::build_launch_plan;
use std::path::PathBuf;

fn main() {
    let path = kvm_launcher::config_path();
    println!("配置文件: {}", path.display());

    // 1) 备份原文件（若有）
    let backup = path.with_extension("json.g3bak");
    let had_original = path.exists();
    if had_original {
        std::fs::copy(&path, &backup).expect("备份原配置失败");
        println!("已备份原配置 → {}", backup.display());
    }

    // 2) 模拟 UI 保存一份配置
    let mut demo = AppConfig::default();
    demo.role = "controller".into();
    demo.peer_address = "192.168.0.48".into();
    demo.hotkeys
        .insert("switch".into(), "Ctrl+Alt+Scroll".into());
    save_config(&path, &demo).expect("写配置失败");
    println!("\n[1] 已从 UI 保存配置：role=controller, peer=192.168.0.48");

    // 3) 模拟启动器重启：从磁盘重新加载
    let loaded = load_config(&path);
    println!(
        "[2] 重启后从磁盘加载：role={}, peer='{}', switch={}",
        loaded.role, loaded.peer_address, loaded.hotkeys["switch"]
    );

    // 4) 构建启动计划并打印真实进程参数
    let install_dir = PathBuf::from("C:\\Program Files\\Longrel");
    let plan = build_launch_plan(&loaded, install_dir);
    println!("[3] 生成的启动计划 (ready={}):", plan.ready);
    for spec in &plan.processes {
        println!(
            "    {:8?} {:25} args={:?}",
            spec.component,
            spec.program
                .file_name()
                .unwrap_or_default()
                .to_string_lossy(),
            spec.args
        );
    }
    if !plan.warnings.is_empty() {
        println!("[!] 已知限制: {}", plan.warnings.join(" "));
    }

    // 5) 断言：配置真正反映到进程参数
    let rustdesk = plan
        .processes
        .iter()
        .find(|p| p.component == kvm_launcher::orchestrator::Component::Rustdesk)
        .unwrap();
    assert_eq!(
        rustdesk.args,
        vec!["--connect", "192.168.0.48:21118"],
        "配置未生效！"
    );
    println!("\n[✓] 配置生效验证通过：peer 地址已进入 rustdesk.exe 的 --connect 参数。");

    // 6) 还原现场
    if had_original {
        std::fs::copy(&backup, &path).expect("还原原配置失败");
        let _ = std::fs::remove_file(&backup);
        println!("[✓] 已还原原配置文件。");
    } else {
        let _ = std::fs::remove_file(&path);
        println!("[✓] 原本无配置文件，已清理演示文件。");
    }
}
