//! 构建脚本：生成界面 / CLI / 配置层共用的完整版本号与构建开关。

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    for var in [
        "DMCL_BUILD_CHANNEL",
        "DMCL_COMMIT_TIME",
        "SOURCE_DATE_EPOCH",
        "DMCL_OS_MANAGED_UPDATES",
    ] {
        println!("cargo:rerun-if-env-changed={var}");
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let in_git_repo = track_git_head(&root);
    let commit_time = resolve_commit_time(&root);
    if commit_time.is_none() && in_git_repo {
        // git 可能只是当前构建环境的 PATH 里没有；换到带 git 的环境时也该重跑，
        // 免得把不带提交时间的版本号一直缓存下去。
        println!("cargo:rerun-if-env-changed=PATH");
        println!(
            "cargo:warning=无法从 git 读取提交时间，显示版本号不带提交时间；请确认 git 可用或设置 DMCL_COMMIT_TIME / SOURCE_DATE_EPOCH"
        );
    }
    let channel = build_channel();
    println!("cargo:rustc-env=DMCL_BUILD_CHANNEL={channel}");
    println!(
        "cargo:rustc-env=DMCL_DISPLAY_VERSION={}",
        display_version(channel, commit_time)
    );
    println!(
        "cargo:rustc-env=DMCL_OS_MANAGED_UPDATES={}",
        if os_managed_updates() { "1" } else { "0" }
    );
}

/// 是否由操作系统管理更新：只有显式设为 `1` 或 `true` 才启用。
fn os_managed_updates() -> bool {
    std::env::var("DMCL_OS_MANAGED_UPDATES").is_ok_and(|value| {
        let value = value.trim();
        value == "1" || value.eq_ignore_ascii_case("true")
    })
}

/// 归一化构建渠道：只有显式 `stable` 才是稳定版，缺省及其他值都按 nightly。
fn build_channel() -> &'static str {
    if std::env::var("DMCL_BUILD_CHANNEL")
        .is_ok_and(|channel| channel.trim().eq_ignore_ascii_case("stable"))
    {
        "stable"
    } else {
        "nightly"
    }
}

/// `CARGO_PKG_VERSION` 加上 nightly 构建的渠道标记与提交时间。
///
/// `DMCL_BUILD_CHANNEL` 缺省视为 nightly，只有显式设为 `stable` 时才使用纯版本号。
fn display_version(channel: &str, commit_time: Option<u64>) -> String {
    let base = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    if channel == "stable" {
        return base;
    }
    match commit_time {
        Some(time) => format!("{base}-nightly+{time}"),
        None => format!("{base}-nightly"),
    }
}

/// 让构建脚本在 HEAD / 当前分支变化后重新运行，避免新提交继续沿用旧提交时间。
///
/// 不依赖 git 命令是否成功：git 不可用时仍直接从 `.git` 解析路径并登记依赖，
/// 否则一次失败的构建会因没有 `rerun-if-changed` 而被 Cargo 一直缓存。
/// 只登记实际存在的文件：Cargo 会把不存在的 `rerun-if-changed` 路径当作每次都
/// 需要重跑，导致没有提交时也反复重新编译下游 crate。
/// 返回是否找到了 git 仓库目录。
fn track_git_head(root: &Path) -> bool {
    let Some((git_dir, common_dir)) = git_dirs(root) else {
        return false;
    };
    let head = git_dir.join("HEAD");
    rerun_if_exists(&head);
    rerun_if_exists(&common_dir.join("packed-refs"));
    if let Ok(text) = std::fs::read_to_string(&head)
        && let Some(reference) = text.trim().strip_prefix("ref:")
    {
        rerun_if_exists(&common_dir.join(reference.trim()));
    }
    true
}

fn rerun_if_exists(path: &Path) {
    if path.exists() {
        println!("cargo:rerun-if-changed={}", path.display());
    }
}

/// 定位 git 目录与公共目录（worktree 的引用和 packed-refs 在公共目录）。
/// 优先问 git，同时兼容 `GIT_DIR` 等配置；git 不可用时再直接读 `.git`。
fn git_dirs(root: &Path) -> Option<(PathBuf, PathBuf)> {
    if let Some(dir) = git_output(root, &["rev-parse", "--git-dir"]) {
        let git_dir = resolve_path(root, &dir);
        let common_dir = git_output(root, &["rev-parse", "--git-common-dir"])
            .map(|dir| resolve_path(root, &dir))
            .unwrap_or_else(|| git_dir.clone());
        return Some((git_dir, common_dir));
    }

    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let text = std::fs::read_to_string(&dot_git).ok()?;
        let dir = text.trim().strip_prefix("gitdir:")?.trim();
        resolve_path(root, dir)
    };
    let common_dir = std::fs::read_to_string(git_dir.join("commondir"))
        .ok()
        .map(|dir| resolve_path(&git_dir, dir.trim()))
        .unwrap_or_else(|| git_dir.clone());
    Some((git_dir, common_dir))
}

fn resolve_path(root: &Path, raw: &str) -> PathBuf {
    let path = PathBuf::from(raw);
    if path.is_absolute() {
        path
    } else {
        root.join(path)
    }
}

fn resolve_commit_time(root: &Path) -> Option<u64> {
    if let Some(time) = env_nonempty("DMCL_COMMIT_TIME").and_then(|time| time.parse().ok()) {
        return Some(time);
    }
    if let Some(time) =
        git_output(root, &["show", "-s", "--format=%ct", "HEAD"]).and_then(|time| time.parse().ok())
    {
        return Some(time);
    }
    env_nonempty("SOURCE_DATE_EPOCH").and_then(|time| time.parse().ok())
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn git_output(root: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8(output.stdout).ok()?;
    let text = text.trim().to_string();
    (!text.is_empty()).then_some(text)
}
