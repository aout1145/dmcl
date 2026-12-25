//! `java add` —— 探测一个 java 可执行文件并加入配置。

use std::path::Path;

use anyhow::{Context, Result, anyhow};
use dmcl_java::JavaDetails;

use super::summary;
use crate::config::{Config, JavaInstallation, normalize_java_input_path};

/// `dacite java add <path>`。
///
/// 路径按 GUI 的做法存成规范化绝对路径；配置里只记 java / javaw 所在的目录。
pub(crate) async fn run(path: &Path, config: &mut Config) -> Result<()> {
    // 配置存 java/javaw 所在的目录；`add` 同时接受目录和可执行文件。
    let dir = normalize_java_input_path(path);
    let executable = dmcl_java::executable(&dir);
    match std::fs::metadata(&executable) {
        Ok(metadata) if metadata.is_file() => {}
        Ok(_) => return Err(anyhow!("不是文件：{}", executable.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!("Java 可执行文件不存在：{}", executable.display()));
        }
        Err(err) => {
            return Err(anyhow!(
                "无法访问 Java 可执行文件：{}（{err}）",
                executable.display()
            ));
        }
    }

    if let Some(existing) = config.java.find(&dir) {
        return Err(anyhow!(
            "该路径已经配置为 Java：{}",
            existing.path.display()
        ));
    }

    let details = JavaDetails::probe(executable.clone())
        .await
        .with_context(|| format!("无法探测 Java：{}", executable.display()))?;
    if !details.is_usable() {
        return Err(anyhow!("无法识别 Java 版本：{}", executable.display()));
    }

    let java = JavaInstallation {
        path: dir,
        major: details.option.major,
        arch: details.option.arch,
    };
    config.java.add_installation(java.clone())?;
    config.save().await?;
    println!("已添加 Java：{} {}", java.path.display(), summary(&java));
    Ok(())
}
