//! NeoForge 的 `META-INF/neoforge.mods.toml`。

use std::fs::File;

use zip::ZipArchive;

use super::{read_text, xforge, ParsedMod, MAX_META_BYTES};
use crate::mods::meta::ModKind;

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Vec<ParsedMod> {
    let Some(text) = read_text(archive, "META-INF/neoforge.mods.toml", MAX_META_BYTES) else {
        return Vec::new();
    };
    xforge::parse(&text, ModKind::NeoForge)
}
