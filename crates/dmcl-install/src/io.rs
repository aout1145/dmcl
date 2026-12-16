//! 写文件的小助手。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result};
use dmcl_mcmeta::layout::absolute;

static TEMP_SEQUENCE: AtomicU64 = AtomicU64::new(0);

/// 原子写文件：先写同目录临时文件，再重命名覆盖目标。
///
/// 写入或重命名失败时删除临时文件；目标文件要么保持原内容，要么变成完整的新内容，
/// 不会出现半截文件。
pub async fn write_safe(path: impl AsRef<Path>, context: &[u8]) -> Result<()> {
    let path = absolute(path);
    let parent = path.parent().context("目标路径没有父目录")?;
    tokio::fs::create_dir_all(parent)
        .await
        .with_context(|| format!("无法创建 {}", parent.display()))?;
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("data");
    let sequence = TEMP_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let temp = parent.join(format!(".{name}.{}-{sequence}.tmp", std::process::id()));
    let result = async {
        tokio::fs::write(&temp, context)
            .await
            .with_context(|| format!("无法写入 {}", temp.display()))?;
        tokio::fs::rename(&temp, &path)
            .await
            .with_context(|| format!("无法写入 {}", path.display()))?;
        Ok::<(), anyhow::Error>(())
    }
    .await;
    if result.is_err() {
        let _ = tokio::fs::remove_file(&temp).await;
    }
    result
}

/// 序列化 + 原子写 JSON（紧凑格式，不缩进）。
pub async fn write_json_safe<T: serde::Serialize>(path: impl AsRef<Path>, value: &T) -> Result<()> {
    let text = serde_json::to_string(value)?;
    write_safe(path, text.as_bytes()).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn writing_creates_parent_directories() {
        let dir = std::env::temp_dir().join(format!("dmcl-install-io-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&dir).await;
        let path = dir.join("a/b/c.txt");

        write_safe(&path, b"hello").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "hello");

        let json_path = dir.join("a/d.json");
        write_json_safe(&json_path, &serde_json::json!({"a": 1}))
            .await
            .unwrap();
        // 紧凑格式（没有多余空格）
        assert_eq!(
            tokio::fs::read_to_string(&json_path).await.unwrap(),
            r#"{"a":1}"#
        );
        // 原子覆盖已有文件，不留临时文件。
        write_json_safe(&json_path, &serde_json::json!({"b": 2}))
            .await
            .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(&json_path).await.unwrap(),
            r#"{"b":2}"#
        );
        let mut entries = tokio::fs::read_dir(json_path.parent().unwrap())
            .await
            .unwrap();
        while let Some(entry) = entries.next_entry().await.unwrap() {
            assert!(
                !entry.file_name().to_string_lossy().ends_with(".tmp"),
                "不应留下临时文件：{}",
                entry.path().display()
            );
        }

        tokio::fs::remove_dir_all(&dir).await.unwrap();
    }
}
