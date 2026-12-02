//! `java add` —— 探测一个 java 可执行文件并加入配置。

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use dmcl_java::JavaDetails;
use dmcl_mcmeta::layout::absolute;

use super::summary;
use crate::config::{same_java_path, unique_java_name, Config, JavaConfig};

/// `dacite java add <path> [--name=<name>]`。
///
/// 路径按 GUI 的做法存成绝对路径；配置里只记 java / javaw 所在的目录。省略
/// `--name` 时按探测结果生成名字，与 `java search` 的命名一致。
pub(crate) async fn run(path: &Path, name: Option<&str>, config: &mut Config) -> Result<()> {
    // 配置存 java/javaw 所在的目录；`add` 同时接受目录和可执行文件。
    let dir = dmcl_java::java_dir(&absolute(path));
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

    if let Some((existing, _)) = config
        .javas
        .iter()
        .find(|(_, java)| same_java_path(&java.path, &dir))
    {
        return Err(anyhow!("该路径已经配置为 Java：{existing}"));
    }

    let details = JavaDetails::probe(executable.clone())
        .await
        .with_context(|| format!("无法探测 Java：{}", executable.display()))?;
    if !details.is_usable() {
        return Err(anyhow!("无法识别 Java 版本：{}", executable.display()));
    }

    let name = match name {
        Some(name) => name.to_string(),
        None => unique_java_name(&config.javas, &details),
    };
    let java = JavaConfig {
        path: dir,
        major: details.option.major,
        arch: details.option.arch,
    };
    config.add_java(&name, java.clone())?;
    config.save().await?;
    println!("已添加 Java：{name} {}", summary(&java));
    Ok(())
}
