//! OptiFine 的本地识别。
//!
//! OptiFine 不提供可用的模组元数据：版本固定写在 `Config.class` 的常量池里，旧版只有
//! coremod 清单标记，新版的 `mods.toml` 里版本固定写成 `1.0.0`。

use std::fs::File;

use zip::ZipArchive;

use super::fml::Declarations;
use super::ParsedMod;
use crate::local::mods::meta::ParsedMeta;
use crate::local::read_entry;
use crate::model::ModLoader;

/// OptiFine 自己声明版本号的类；不同安装方式放在不同目录。
const CONFIG_CLASSES: [&str; 4] = [
    "Config.class",
    "net/optifine/Config.class",
    "srg/net/optifine/Config.class",
    "notch/net/optifine/Config.class",
];

/// 单个类文件允许的最大解压大小。
const MAX_CLASS_BYTES: u64 = 512 * 1024;

/// 官方 jar 里没有 logo，用 optifine.net 的 `images/of16r.png`（放大到 128×128）。
const ICON: &[u8] = include_bytes!("optifine.png");

/// 按 jar 内容识别 OptiFine；不是 OptiFine 时返回 `None`。
///
/// `forge_meta` 表示已经从 `mods.toml` 里解析出 OptiFine 条目。加载器只在确实能被
/// Forge 加载时标记：1.13 起 Forge 改用 ModLauncher，不再读取 `TweakClass`。
pub(crate) fn parse(
    archive: &mut ZipArchive<File>,
    declarations: &Declarations,
    forge_meta: bool,
) -> Option<ParsedMod> {
    let version = version(archive);
    let is_optifine = version.is_some() || declarations.classes().any(is_entry_class);
    if !is_optifine {
        return None;
    }

    let loader =
        supports_forge(declarations, forge_meta, version.as_deref()).then_some(ModLoader::Forge);
    Some(ParsedMod {
        meta: ParsedMeta {
            loader,
            id: Some("optifine".to_string()),
            name: "OptiFine".to_string(),
            version,
            description: None,
            icon: Some(ICON.to_vec()),
        },
        icon_path: None,
    })
}

/// 服务或 coremod 入口类是否属于 OptiFine。
fn is_entry_class(class: &str) -> bool {
    class
        .split('.')
        .next()
        .is_some_and(|package| package.eq_ignore_ascii_case("optifine"))
}

fn supports_forge(declarations: &Declarations, forge_meta: bool, version: Option<&str>) -> bool {
    if forge_meta || !declarations.services.is_empty() {
        return true;
    }
    version.is_some_and(mc_version_before_1_13)
        && declarations
            .coremods
            .iter()
            .any(|class| is_entry_class(class))
}

/// `1.12.2_HD_U_G5` → `1.12.2`；只有 launchwrapper 时代的 Forge 读取 `TweakClass`。
fn mc_version_before_1_13(version: &str) -> bool {
    let mut parts = version
        .split('_')
        .next()
        .unwrap_or_default()
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0));
    parts.next() == Some(1) && parts.next().is_some_and(|minor| minor < 13)
}

fn version(archive: &mut ZipArchive<File>) -> Option<String> {
    CONFIG_CLASSES.iter().find_map(|path| {
        let bytes = read_entry(archive, path, MAX_CLASS_BYTES)?;
        constant_version(&bytes)
    })
}

/// 在类文件常量池里找 `OptiFine_<版本>`；常量池的字符串是明文 UTF-8。
fn constant_version(bytes: &[u8]) -> Option<String> {
    const PREFIX: &[u8] = b"OptiFine_";

    bytes
        .windows(PREFIX.len())
        .enumerate()
        .find_map(|(offset, window)| {
            if window != PREFIX {
                return None;
            }
            let rest = &bytes[offset + PREFIX.len()..];
            let end = rest
                .iter()
                .position(|byte| !is_version_byte(*byte))
                .unwrap_or(rest.len());
            let version = std::str::from_utf8(&rest[..end]).ok()?;
            version
                .starts_with(|character: char| character.is_ascii_digit())
                .then(|| version.to_string())
        })
}

fn is_version_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.')
}
