//! `java search` —— 扫描本机 Java，合并进全局配置并保存。
//!
//! `--dry-run` 只打印本次会做的修改；`--prune` 额外删除无法执行或版本不可用的条目。

use anyhow::Result;
use dialoguer::console::Style;
use dmcl_java::{default_java_roots, find_java};

use super::summary;
use crate::config::{configs_from_details, invalid_java_names, merge_javas, Config, JavaConfigs};

/// `dacite java search [--dry-run] [--prune]`。
pub(crate) async fn run(config: &mut Config, dry_run: bool, prune: bool) -> Result<()> {
    let found = configs_from_details(find_java(&default_java_roots()).await);

    if dry_run {
        let (projected, added) = preview_merge(&config.javas, &found);
        let removed = if prune {
            invalid_java_names(&config.javas).await
        } else {
            Vec::new()
        };
        print_preview(&projected, &config.javas, &added, &removed);
        return Ok(());
    }

    // 先探测旧条目，再合并新扫描到的 Java；新条目刚刚探测成功，不需要再跑一遍。
    let invalid = if prune {
        invalid_java_names(&config.javas).await
    } else {
        Vec::new()
    };
    let removed = config.remove_javas(&invalid);
    let added = merge_javas(&mut config.javas, &found);
    config.save().await?;

    println!("搜索到 {} 个 Java，新加入 {added} 个。", found.len());
    if removed > 0 {
        println!("已移除 {removed} 个失效条目：{}", invalid.join("、"));
    }
    if config.javas.is_empty() {
        println!("还没有配置任何 Java。");
    } else {
        println!("已配置的 Java：");
        for (name, java) in &config.javas {
            println!("{name} {}", Style::new().dim().apply_to(summary(java)));
        }
    }
    Ok(())
}

/// 在副本上合并一次，返回合并后的表与新增的键（保持合并后的顺序）。
///
/// 同一路径换个名字出现时只会刷新已有条目，不算新增。
fn preview_merge(javas: &JavaConfigs, found: &JavaConfigs) -> (JavaConfigs, Vec<String>) {
    let mut merged = javas.clone();
    merge_javas(&mut merged, found);
    let added = merged
        .keys()
        .filter(|name| !javas.contains_key(*name))
        .cloned()
        .collect();
    (merged, added)
}

fn print_preview(
    projected: &JavaConfigs,
    original: &JavaConfigs,
    added: &[String],
    removed: &[String],
) {
    if added.is_empty() && removed.is_empty() {
        println!("没有需要新增或移除的 Java。");
    }
    if !added.is_empty() {
        println!("将新增 {} 个 Java：", added.len());
        for name in added {
            if let Some(java) = projected.get(name) {
                println!("  {name} {}", Style::new().dim().apply_to(summary(java)));
            }
        }
    }
    if !removed.is_empty() {
        println!("将移除 {} 个失效条目：", removed.len());
        for name in removed {
            if let Some(java) = original.get(name) {
                println!("  {name} {}", Style::new().dim().apply_to(summary(java)));
            }
        }
    }
    println!("dry-run：配置未修改。");
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use dmcl_mcmeta::os::Arch;

    use super::*;
    use crate::config::JavaConfig;

    fn entry(path: &str, major: u32) -> JavaConfig {
        JavaConfig {
            path: PathBuf::from(path),
            major,
            arch: Arch::X86_64,
        }
    }

    #[test]
    fn preview_merge_only_reports_new_paths() {
        let existing = JavaConfigs::from([("manual".to_string(), entry("/jdk17", 17))]);
        let found = JavaConfigs::from([
            ("scanned-other-name".to_string(), entry("/jdk17", 21)),
            ("scanned-new".to_string(), entry("/jdk21", 21)),
        ]);

        let (merged, added) = preview_merge(&existing, &found);
        assert_eq!(added, ["scanned-new"]);
        assert_eq!(merged.len(), 2);
        // 同一路径只刷新缓存，不新增条目
        assert_eq!(merged.get("manual").unwrap().major, 21);
    }
}
