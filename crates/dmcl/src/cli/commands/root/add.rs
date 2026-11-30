//! `root add` —— 添加具名 Minecraft 根目录。

use std::path::Path;

use anyhow::{anyhow, Result};
use dmcl_mcmeta::layout::absolute;

use crate::config::Config;

/// `dacite root add <dir> [--name=<name>]`。
///
/// 路径按输入原样保存，配置里仍可以是相对路径；只在这里确认它现在确实存在。
pub(crate) async fn run(path: &Path, name: Option<&str>, config: &mut Config) -> Result<()> {
    let resolved = absolute(path);
    match std::fs::metadata(&resolved) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => return Err(anyhow!("不是目录：{}", resolved.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Err(anyhow!("目录不存在：{}", resolved.display()));
        }
        Err(err) => return Err(anyhow!("无法访问目录：{}（{err}）", resolved.display())),
    }

    let name = match name {
        Some(name) => name.to_string(),
        None => infer_name(path)?,
    };
    config.add_minecraft_root(&name, path.to_path_buf())?;
    config.save().await?;
    println!("已添加目录：{name}（{}）", path.display());
    Ok(())
}

/// 省掉 `--name` 时用路径最后一段作为目录名称。
fn infer_name(path: &Path) -> Result<String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .map(str::to_string)
        .ok_or_else(|| anyhow!("无法从路径推断目录名称，请用 --name 指定"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_name_comes_from_the_last_path_component() {
        assert_eq!(infer_name(Path::new("/mc/one")).unwrap(), "one");
        assert_eq!(infer_name(Path::new("mc/one/")).unwrap(), "one");
        assert!(infer_name(Path::new("/")).is_err());
        assert!(infer_name(Path::new(".")).is_err());
    }
}
