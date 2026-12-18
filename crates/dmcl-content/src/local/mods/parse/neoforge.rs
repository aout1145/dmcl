//! NeoForge 的 `META-INF/neoforge.mods.toml`。

use std::fs::File;

use zip::ZipArchive;

use super::{MAX_META_BYTES, ParsedMod, read_text, xforge};
use crate::model::Loader;

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Vec<ParsedMod> {
    let Some(text) = read_text(archive, "META-INF/neoforge.mods.toml", MAX_META_BYTES) else {
        return Vec::new();
    };
    xforge::parse(&text, Loader::NeoForge)
}
