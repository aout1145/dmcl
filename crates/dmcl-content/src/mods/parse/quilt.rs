//! Quilt 的 `quilt.mod.json`。

use std::collections::BTreeMap;
use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::icon::IconSpec;
use super::{environment, non_empty, read_text, Contact, ParsedMod, StringList, MAX_META_BYTES};
use crate::mods::meta::{ModConflict, ModDependency, ModKind, ModMeta};

#[derive(Deserialize)]
struct QuiltModJson {
    #[serde(default)]
    quilt_loader: Option<QuiltLoader>,
    #[serde(default)]
    minecraft: Option<QuiltMinecraft>,
}

#[derive(Deserialize)]
struct QuiltLoader {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    metadata: Option<QuiltMetadata>,
    #[serde(default)]
    depends: Vec<QuiltDependency>,
    #[serde(default)]
    breaks: Vec<QuiltDependency>,
}

#[derive(Deserialize, Default)]
struct QuiltMetadata {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    contributors: BTreeMap<String, StringList>,
    #[serde(default)]
    contact: Option<Contact>,
    #[serde(default)]
    icon: Option<IconSpec>,
}

#[derive(Deserialize)]
struct QuiltDependency {
    id: String,
    #[serde(default)]
    versions: Option<String>,
}

#[derive(Deserialize)]
struct QuiltMinecraft {
    #[serde(default)]
    environment: Option<String>,
}

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Option<ParsedMod> {
    let text = read_text(archive, "quilt.mod.json", MAX_META_BYTES)?;
    let json: QuiltModJson = serde_json::from_str(&text).ok()?;
    let loader = json.quilt_loader?;
    let id = non_empty(Some(loader.id))?;
    let metadata = loader.metadata.unwrap_or_default();

    let mut minecraft_range = None;
    let mut loader_range = None;
    let mut dependencies = Vec::new();
    for dependency in loader.depends {
        let Some(dep_id) = non_empty(Some(dependency.id)) else {
            continue;
        };
        let version_range = non_empty(dependency.versions);
        if dep_id.eq_ignore_ascii_case("minecraft") {
            minecraft_range = version_range;
        } else if dep_id.eq_ignore_ascii_case("quilt_loader") {
            loader_range = version_range;
        } else {
            dependencies.push(ModDependency {
                id: dep_id,
                version_range,
                required: true,
                side: None,
            });
        }
    }
    let conflicts = loader
        .breaks
        .into_iter()
        .filter_map(|dependency| {
            let id = non_empty(Some(dependency.id))?;
            Some(ModConflict {
                id,
                version_range: non_empty(dependency.versions),
                side: None,
            })
        })
        .collect();

    let contact = metadata.contact.unwrap_or_default();
    Some(ParsedMod {
        meta: ModMeta {
            kind: ModKind::Quilt,
            id: id.clone(),
            name: non_empty(metadata.name).unwrap_or(id),
            version: non_empty(loader.version),
            icon: None,
            description: non_empty(metadata.description),
            authors: metadata
                .contributors
                .into_keys()
                .filter(|name| !name.trim().is_empty())
                .collect(),
            license: non_empty(metadata.license),
            homepage: non_empty(contact.homepage),
            environment: environment(
                json.minecraft
                    .and_then(|minecraft| minecraft.environment)
                    .as_deref(),
            ),
            loader_range,
            minecraft_range,
            dependencies,
            conflicts,
        },
        icon_path: metadata.icon.and_then(IconSpec::path),
    })
}
