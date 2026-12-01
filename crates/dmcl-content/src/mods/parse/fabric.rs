//! Fabric 的 `fabric.mod.json`。

use std::collections::BTreeMap;
use std::fs::File;

use serde::Deserialize;
use zip::ZipArchive;

use super::icon::IconSpec;
use super::{environment, non_empty, read_text, Contact, ParsedMod, StringList, MAX_META_BYTES};
use crate::mods::meta::{ModConflict, ModDependency, ModKind, ModMeta};

#[derive(Deserialize)]
struct FabricModJson {
    id: String,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    authors: Vec<Author>,
    #[serde(default)]
    contact: Contact,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    icon: Option<IconSpec>,
    #[serde(default)]
    environment: Option<String>,
    #[serde(default)]
    depends: BTreeMap<String, StringList>,
    #[serde(default)]
    recommends: BTreeMap<String, StringList>,
    #[serde(default)]
    suggests: BTreeMap<String, StringList>,
    #[serde(default)]
    breaks: BTreeMap<String, StringList>,
    #[serde(default)]
    conflicts: BTreeMap<String, StringList>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Author {
    Name(String),
    Detailed { name: String },
}

impl Author {
    fn into_name(self) -> Option<String> {
        match self {
            Self::Name(name) => non_empty(Some(name)),
            Self::Detailed { name } => non_empty(Some(name)),
        }
    }
}

pub(crate) fn parse(archive: &mut ZipArchive<File>) -> Option<ParsedMod> {
    let text = read_text(archive, "fabric.mod.json", MAX_META_BYTES)?;
    let mut json: FabricModJson = serde_json::from_str(&text).ok()?;
    let id = non_empty(Some(json.id))?;
    let name = non_empty(json.name).unwrap_or_else(|| id.clone());

    let minecraft_range = take_range(&mut json.depends, "minecraft");
    let loader_range = take_range(&mut json.depends, "fabricloader");
    let mut dependencies = dependency_list(&json.depends, true);
    dependencies.extend(dependency_list(&json.recommends, false));
    dependencies.extend(dependency_list(&json.suggests, false));

    let mut conflicts = conflict_list(&json.breaks);
    conflicts.extend(conflict_list(&json.conflicts));

    Some(ParsedMod {
        meta: ModMeta {
            kind: ModKind::Fabric,
            id,
            name,
            version: non_empty(json.version),
            icon: None,
            description: non_empty(json.description),
            authors: json
                .authors
                .into_iter()
                .filter_map(Author::into_name)
                .collect(),
            license: non_empty(json.license),
            homepage: non_empty(json.contact.homepage),
            environment: environment(json.environment.as_deref()),
            loader_range,
            minecraft_range,
            dependencies,
            conflicts,
        },
        icon_path: json.icon.and_then(IconSpec::path),
    })
}

fn take_range(dependencies: &mut BTreeMap<String, StringList>, id: &str) -> Option<String> {
    dependencies.remove(id).and_then(|value| range_text(&value))
}

fn dependency_list(
    dependencies: &BTreeMap<String, StringList>,
    required: bool,
) -> Vec<ModDependency> {
    dependencies
        .iter()
        .map(|(id, value)| ModDependency {
            id: id.clone(),
            version_range: range_text(value),
            required,
            side: None,
        })
        .collect()
}

fn conflict_list(conflicts: &BTreeMap<String, StringList>) -> Vec<ModConflict> {
    conflicts
        .iter()
        .map(|(id, range)| ModConflict {
            id: id.clone(),
            version_range: range_text(range),
            side: None,
        })
        .collect()
}

fn range_text(value: &StringList) -> Option<String> {
    let ranges: Vec<_> = value
        .clone()
        .into_vec()
        .into_iter()
        .filter_map(|range| non_empty(Some(range)))
        .collect();
    (!ranges.is_empty()).then(|| ranges.join(" || "))
}
