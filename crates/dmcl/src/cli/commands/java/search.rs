//! `java search` —— 扫描本机 Java，合并进全局配置并保存。
//!
//! `--dry-run` 只打印本次会做的修改；`--prune` 额外删除无法执行或版本不可用的条目。

use std::path::PathBuf;

use anyhow::Result;
use dialoguer::console::Style;
use dmcl_java::{default_java_roots, find_java};

use super::summary;
use crate::cli::commands::print_item;
use crate::config::{
    Config, JavaInstallations, configs_from_details, invalid_java_paths, merge_javas,
};

/// `dacite java search [--dry-run] [--prune]`。
pub(crate) async fn run(config: &mut Config, dry_run: bool, prune: bool) -> Result<()> {
    let found = configs_from_details(find_java(&default_java_roots()).await);

    if dry_run {
        let (projected, added) = preview_merge(&config.java.installations, &found);
        let removed = if prune {
            invalid_java_paths(&config.java.installations).await
        } else {
            Vec::new()
        };
        print_preview(&projected, &config.java.installations, &added, &removed);
        return Ok(());
    }

    // 先探测旧条目，再合并新扫描到的 Java；新条目刚刚探测成功，不需要再跑一遍。
    let invalid = if prune {
        invalid_java_paths(&config.java.installations).await
    } else {
        Vec::new()
    };
    let removed = config.remove_java_paths(&invalid);
    let added = merge_javas(&mut config.java.installations, &found);
    config.save().await?;

    println!("搜索到 {} 个 Java，新加入 {added} 个。", found.len());
    if removed > 0 {
        let removed_text: Vec<String> = invalid
            .iter()
            .map(|path| path.display().to_string())
            .collect();
        println!("已移除 {removed} 个失效条目：{}", removed_text.join("、"));
    }
    if config.java.installations.is_empty() {
        println!("还没有配置任何 Java。");
    } else {
        for java in &config.java.installations {
            print_item(false, &java.path.display().to_string(), &summary(java));
        }
    }
    Ok(())
}

/// 在副本上合并一次，返回合并后的列表与新增路径（保持合并后的顺序）。
fn preview_merge(
    javas: &JavaInstallations,
    found: &JavaInstallations,
) -> (JavaInstallations, Vec<PathBuf>) {
    let mut merged = javas.clone();
    merge_javas(&mut merged, found);
    let existing: Vec<PathBuf> = javas.iter().map(|java| java.path.clone()).collect();
    let added = merged
        .iter()
        .filter(|java| !existing.contains(&java.path))
        .map(|java| java.path.clone())
        .collect();
    (merged, added)
}

fn print_preview(
    projected: &JavaInstallations,
    original: &JavaInstallations,
    added: &[PathBuf],
    removed: &[PathBuf],
) {
    if added.is_empty() && removed.is_empty() {
        println!("没有需要新增或移除的 Java。");
    }
    if !added.is_empty() {
        println!("将新增 {} 个 Java：", added.len());
        for path in added {
            if let Some(java) = projected.iter().find(|java| &java.path == path) {
                println!(
                    "  {}  {}",
                    path.display(),
                    Style::new().dim().apply_to(summary(java))
                );
            }
        }
    }
    if !removed.is_empty() {
        println!("将移除 {} 个失效条目：", removed.len());
        for path in removed {
            if let Some(java) = original.iter().find(|java| &java.path == path) {
                println!(
                    "  {}  {}",
                    path.display(),
                    Style::new().dim().apply_to(summary(java))
                );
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
    use crate::config::JavaInstallation;

    fn entry(path: &str, major: u32) -> JavaInstallation {
        JavaInstallation {
            path: PathBuf::from(path),
            major,
            arch: Arch::X86_64,
        }
    }

    #[test]
    fn preview_merge_only_reports_new_paths() {
        let base =
            std::env::temp_dir().join(format!("dmcl-java-search-preview-{}", std::process::id()));
        let jdk17 = base.join("jdk17");
        let jdk21 = base.join("jdk21");
        let existing = vec![entry(jdk17.to_str().unwrap(), 17)];
        let found = vec![
            entry(jdk17.to_str().unwrap(), 21),
            entry(jdk21.to_str().unwrap(), 21),
        ];

        let (merged, added) = preview_merge(&existing, &found);
        assert_eq!(added, [jdk21]);
        assert_eq!(merged.len(), 2);
        // 同一路径只刷新缓存，不新增条目
        assert_eq!(merged[0].major, 21);
    }
}
