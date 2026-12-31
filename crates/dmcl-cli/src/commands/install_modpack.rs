//! `install-modpack` —— 安装本地 Modrinth / CurseForge 整合包。

use std::path::Path;
use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_content::{Providers, effective_api_key};
use dmcl_install::validate_version_name;
use dmcl_modpack::resolve_local;

use dmcl_config::Config;

use super::handle_event;
use super::install::{check_availability, release_date};
use crate::cancel::cancel_on_ctrl_c;
use crate::progress::ProgressPrinter;

/// `dacite install-modpack <file> [--name <name>]`。
pub(crate) async fn run(
    file: &Path,
    name: Option<&str>,
    config: &Config,
    root_path: &Path,
) -> Result<()> {
    let source = config.download_source();
    let api_key = effective_api_key(config.download.curseforge_api_key()).map(str::to_string);
    let providers = Providers::new(source.clone(), api_key.as_deref());
    let pack = resolve_local(file, &providers)
        .await
        .with_context(|| format!("无法解析整合包 {}", file.display()))?;

    let version = pack
        .version
        .as_deref()
        .map(|version| format!(" {version}"))
        .unwrap_or_default();
    println!(
        "整合包 {}{version}（{}）",
        pack.name,
        pack.format.display_name()
    );
    println!("Minecraft {}", pack.minecraft_version);
    for loader in &pack.loaders {
        println!("使用 {} {}", loader.kind.display_name(), loader.version);
    }
    if pack.skipped_files > 0 {
        println!("跳过 {} 个客户端不支持的文件", pack.skipped_files);
    }
    if !pack.files.is_empty() {
        println!("待下载 {} 个文件", pack.files.len());
    }

    let date = release_date(&source, &pack.minecraft_version).await?;
    let loaders: Vec<_> = pack
        .loaders
        .iter()
        .map(|loader| (loader.kind, loader.version.clone()))
        .collect();
    check_availability(&loaders, &pack.minecraft_version, &date)?;
    let version_name = match name {
        Some(name) => {
            validate_version_name(name)?;
            name.to_string()
        }
        None => pack.suggested_name(),
    };
    validate_version_name(&version_name)?;
    println!("安装为 {version_name}");

    let options = Arc::new(config.install_options(source, root_path)?);
    let spec = pack.install_spec(version_name);
    let mut printer = ProgressPrinter::new();
    let graph = dmcl_modpack::install_modpack_task(options, spec, Arc::new(pack));
    cancel_on_ctrl_c(graph.cancel_handle(), printer.cancelled_flag());
    let result = graph
        .run(|event| handle_event(&mut printer, event))
        .await
        .map(|_| ());
    printer.finish();
    result
}
