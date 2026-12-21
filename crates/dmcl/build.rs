//! 构建脚本：生成界面 / CLI 使用的完整版本号，并把图标与版本信息编译进 Windows
//! 可执行文件。
//!
//! 提交时间优先读取环境变量，其次从 git 仓库获取；资源编译器和产物都是 Windows
//! 专用的，所以只在宿主是 Windows 时执行；从别的平台交叉编译时不出图标，但不影响构建。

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
    track_git_head(&root);
    let commit_time = resolve_commit_time(&root);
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

    #[cfg(windows)]
    windows_resources();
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
fn track_git_head(root: &Path) {
    let Some(git_dir) = git_output(root, &["rev-parse", "--git-dir"]) else {
        return;
    };
    let git_dir = PathBuf::from(git_dir);
    let git_dir = if git_dir.is_absolute() {
        git_dir
    } else {
        root.join(git_dir)
    };
    println!("cargo:rerun-if-changed={}", git_dir.join("HEAD").display());
    println!(
        "cargo:rerun-if-changed={}",
        git_dir.join("packed-refs").display()
    );
    if let Some(reference) = git_output(root, &["symbolic-ref", "-q", "HEAD"]) {
        println!(
            "cargo:rerun-if-changed={}",
            git_dir.join(reference).display()
        );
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

#[cfg(windows)]
fn windows_resources() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let icon = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/icon.ico");
    println!("cargo:rerun-if-changed={}", icon.display());

    let mut res = winresource::WindowsResource::new();
    res.set_icon(&icon.to_string_lossy());
    res.set("FileDescription", "Dacite");
    res.set("ProductName", "Dacite");
    res.set("CompanyName", "a_out_");
    res.set("OriginalFilename", "dacite.exe");
    res.set("LegalCopyright", "Copyright © a_out_. GPL-3.0-or-later.");
    res.compile().expect("编译 Windows 资源失败");
}
