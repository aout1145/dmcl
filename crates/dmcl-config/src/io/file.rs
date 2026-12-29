//! 配置文件原子写、权限收紧与恢复备份。

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

/// 原子写用的临时文件：目标同目录的 `<stem>.<pid>.<ext>`。
///
/// 例：`dmcl.json` → `dmcl.<pid>.json`。不同进程的 PID 不同，不会争用同一个临时文件。
pub(super) fn temp_path(path: &Path) -> PathBuf {
    let mut name = path.file_stem().map_or_else(
        || std::ffi::OsString::from("dmcl"),
        |stem| stem.to_os_string(),
    );
    name.push(format!(".{}", std::process::id()));
    if let Some(extension) = path.extension() {
        name.push(".");
        name.push(extension);
    }
    path.with_file_name(name)
}

/// 收紧目录权限；Unix 下仅当前用户可读写执行。
pub(super) async fn restrict_dir(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧文件权限；Unix 下仅当前用户可读写。
pub(super) async fn restrict_file(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).await?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧目录权限；Unix 下仅当前用户可读写执行。
fn restrict_dir_sync(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 收紧文件权限；Unix 下仅当前用户可读写。
fn restrict_file_sync(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// 异步原子写入配置文本：先写同目录临时文件，再 rename 覆盖。
pub(super) async fn write_atomic(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .with_context(|| format!("无法创建配置目录 {}", parent.display()))?;
        restrict_dir(parent)
            .await
            .with_context(|| format!("无法设置配置目录权限 {}", parent.display()))?;
    }

    // 先写同目录的临时文件，再 rename 覆盖：读者只会看到旧文件或完整的新文件。
    let temp = temp_path(path);
    let result = async {
        tokio::fs::write(&temp, text).await?;
        restrict_file(&temp).await?;
        tokio::fs::rename(&temp, path).await
    }
    .await;
    if let Err(err) = result {
        let _ = tokio::fs::remove_file(&temp).await;
        return Err(err).with_context(|| format!("无法写入配置文件 {}", path.display()));
    }
    Ok(())
}

/// 同步原子写入配置文本。
pub(super) fn write_atomic_sync(path: &Path, text: &str) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("无法创建配置目录 {}", parent.display()))?;
        restrict_dir_sync(parent)
            .with_context(|| format!("无法设置配置目录权限 {}", parent.display()))?;
    }

    let temp = temp_path(path);
    let result = (|| -> std::io::Result<()> {
        std::fs::write(&temp, text)?;
        restrict_file_sync(&temp)?;
        std::fs::rename(&temp, path)
    })();
    if let Err(err) = result {
        let _ = std::fs::remove_file(&temp);
        return Err(err).with_context(|| format!("无法写入配置文件 {}", path.display()));
    }
    Ok(())
}

/// 备份文件名：`<原名>.bak-<pid>-<时间戳>[-N]`，避免覆盖已有备份。
fn backup_path(path: &Path) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    let name = path.file_name().map_or_else(
        || "dmcl.json".to_string(),
        |name| name.to_string_lossy().to_string(),
    );
    let base = path.with_file_name(format!("{name}.bak-{}-{stamp}", std::process::id()));
    if !base.exists() {
        return base;
    }
    let mut suffix = 1;
    loop {
        let candidate = path.with_file_name(format!(
            "{name}.bak-{}-{stamp}.{suffix}",
            std::process::id()
        ));
        if !candidate.exists() {
            return candidate;
        }
        suffix += 1;
    }
}

pub(super) async fn backup_file(path: &Path) -> std::io::Result<PathBuf> {
    let backup = backup_path(path);
    tokio::fs::copy(path, &backup).await?;
    restrict_file(&backup).await?;
    Ok(backup)
}

pub(super) fn backup_file_sync(path: &Path) -> std::io::Result<PathBuf> {
    let backup = backup_path(path);
    std::fs::copy(path, &backup)?;
    restrict_file_sync(&backup)?;
    Ok(backup)
}
