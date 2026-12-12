//! 解 × 已装 → 文件级操作计划。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::installed::InstalledContent;
use crate::manifest::Manifest;
use crate::model::{ContentType, PackageFile, Relation};
use crate::resolve::{Conflict, Missing, Resolution};

/// 一次安装 / 更新 / 清理要做的事。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    pub install: Vec<PlannedFile>,
    pub remove: Vec<PathBuf>,
    pub missing: Vec<Missing>,
    /// 清单命中，但这次求解没有覆盖全部已装根，需要用户确认。
    pub review: Vec<PathBuf>,
    pub conflicts: Vec<Conflict>,
    pub suggestions: Vec<Relation>,
    pub warnings: Vec<String>,
}

/// 一个要下载并落盘的文件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    pub kind: ContentType,
    pub file: PackageFile,
    pub save_to: PathBuf,
}

/// 按内容哈希生成计划，不比较版本号。
///
/// `新增 = 闭包文件 \ 磁盘文件`，`删除 = 清单哈希 \ 闭包文件`；只有本次求解覆盖了
/// 所有已装根时才自动删除，否则放进 `review`。清单和已装文件都只算同一内容类型。
pub fn plan(
    game_dir: &Path,
    installed: &[InstalledContent],
    resolution: &Resolution,
    manifest: &Manifest,
) -> Plan {
    let mut plan = Plan {
        install: Vec::new(),
        remove: Vec::new(),
        missing: resolution.missing.clone(),
        review: Vec::new(),
        conflicts: resolution.conflicts.clone(),
        suggestions: resolution.suggestions.clone(),
        warnings: resolution.warnings.clone(),
    };

    // 清单和计划都是按内容类型分开的：其它类型的文件不参与这一轮的去重、清理和完整性判断。
    let installed: Vec<&InstalledContent> = installed
        .iter()
        .filter(|item| item.content.kind == resolution.kind)
        .collect();
    let disk: BTreeMap<&str, &PathBuf> = installed
        .iter()
        .filter(|item| !item.content.sha1.is_empty())
        .map(|item| (item.content.sha1.as_str(), &item.content.path))
        .collect();
    let dir = game_dir.join(resolution.kind.dir());

    let mut wanted = BTreeSet::new();
    let mut planned = BTreeSet::new();
    let mut used: BTreeSet<PathBuf> = installed
        .iter()
        .map(|item| item.content.path.clone())
        .collect();

    for version in &resolution.versions {
        let Some(file) = version.primary_file() else {
            plan.missing.push(Missing {
                project: version.project.clone(),
                reason: "版本没有文件".to_string(),
            });
            continue;
        };
        let Some(sha1) = &file.sha1 else {
            plan.missing.push(Missing {
                project: version.project.clone(),
                reason: "文件没有 sha1，无法校验".to_string(),
            });
            continue;
        };
        wanted.insert(sha1.clone());
        if disk.contains_key(sha1.as_str()) || !planned.insert(sha1.clone()) {
            continue;
        }
        if file.url.is_none() {
            plan.missing.push(Missing {
                project: version.project.clone(),
                reason: "平台不提供下载地址".to_string(),
            });
            continue;
        }

        let save_to = unique_path(&dir, &file.filename, sha1, &used);
        used.insert(save_to.clone());
        plan.install.push(PlannedFile {
            kind: resolution.kind,
            file: file.clone(),
            save_to,
        });
    }

    // 只清理清单里的文件；用户文件永不自动删除。
    let complete = resolution.missing.is_empty()
        && installed
            .iter()
            .all(|item| item.managed || item.identified.is_some());
    for hash in &manifest.dependencies {
        if wanted.contains(hash) {
            continue;
        }
        let Some(path) = disk.get(hash.as_str()) else {
            continue;
        };
        if path
            .file_name()
            .is_some_and(|name| name.to_string_lossy().ends_with(".disabled"))
        {
            continue;
        }
        if complete {
            plan.remove.push((*path).clone());
        } else {
            plan.review.push((*path).clone());
        }
    }

    plan
}

/// 目标文件名已存在且内容不同时，加 `-<sha1 前 8 位>` 后缀，绝不覆盖已有文件。
fn unique_path(dir: &Path, filename: &str, sha1: &str, used: &BTreeSet<PathBuf>) -> PathBuf {
    let candidate = dir.join(filename);
    if !used.contains(&candidate) {
        return candidate;
    }

    let suffix = &sha1[..sha1.len().min(8)];
    let name = Path::new(filename);
    let stem = name
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = name
        .extension()
        .map(|ext| ext.to_string_lossy().into_owned());

    for index in 0.. {
        let number = if index == 0 {
            String::new()
        } else {
            format!("-{index}")
        };
        let file = match &extension {
            Some(extension) => format!("{stem}-{suffix}{number}.{extension}"),
            None => format!("{stem}-{suffix}{number}"),
        };
        let path = dir.join(file);
        if !used.contains(&path) {
            return path;
        }
    }
    unreachable!("总能找到一个未使用的文件名")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::LocalContent;
    use crate::model::{Channel, ProjectRef, ProjectVersion, ProviderId, RelationKind};
    use crate::resolve::Resolution;

    fn project(id: &str) -> ProjectRef {
        ProjectRef::new(ProviderId::Modrinth, id)
    }

    fn file(name: &str, sha1: &str) -> PackageFile {
        PackageFile {
            filename: name.to_string(),
            url: Some(format!("https://example.com/{name}")),
            primary: true,
            size: 1,
            sha1: Some(sha1.to_string()),
            sha512: None,
        }
    }

    fn version(id: &str, files: Vec<PackageFile>) -> ProjectVersion {
        ProjectVersion {
            project: project(id),
            id: format!("{id}-1"),
            version: "1".to_string(),
            channel: Channel::Release,
            game_versions: vec!["1.20.1".to_string()],
            loaders: vec!["fabric".to_string()],
            relations: Vec::new(),
            files,
        }
    }

    fn resolution(versions: Vec<ProjectVersion>, missing: Vec<Missing>) -> Resolution {
        Resolution {
            provider: ProviderId::Modrinth,
            kind: ContentType::Mod,
            roots: Vec::new(),
            versions,
            missing,
            conflicts: Vec::new(),
            suggestions: Vec::new(),
            warnings: Vec::new(),
        }
    }

    fn installed(path: &str, sha1: &str, managed: bool, identified: bool) -> InstalledContent {
        InstalledContent {
            content: LocalContent {
                path: PathBuf::from(path),
                kind: ContentType::Mod,
                sha1: sha1.to_string(),
                entries: Vec::new(),
            },
            managed,
            identified: identified.then(|| version("known", Vec::new())),
        }
    }

    #[test]
    fn installs_files_that_are_not_on_disk() {
        let manifest = Manifest::default();
        let plan = plan(
            Path::new("/game"),
            &[],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &manifest,
        );

        assert_eq!(plan.install.len(), 1);
        assert_eq!(plan.install[0].save_to, Path::new("/game/mods/a.jar"));
    }

    #[test]
    fn skips_files_already_on_disk_by_hash() {
        let manifest = Manifest::default();
        let plan = plan(
            Path::new("/game"),
            &[installed("/game/mods/renamed.jar", "aa", false, true)],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &manifest,
        );

        assert!(plan.install.is_empty());
    }

    #[test]
    fn removes_stale_managed_files_only_when_the_closure_is_complete() {
        let mut manifest = Manifest::default();
        manifest.dependencies.insert("bb".to_string());

        let complete = plan(
            Path::new("/game"),
            &[
                installed("/game/mods/stale.jar", "bb", true, true),
                installed("/game/mods/user.jar", "cc", false, true),
            ],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &manifest,
        );
        assert_eq!(complete.remove, [PathBuf::from("/game/mods/stale.jar")]);

        let incomplete = plan(
            Path::new("/game"),
            &[
                installed("/game/mods/stale.jar", "bb", true, true),
                installed("/game/mods/unknown.jar", "dd", false, false),
            ],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &manifest,
        );
        assert!(incomplete.remove.is_empty());
        assert_eq!(incomplete.review, [PathBuf::from("/game/mods/stale.jar")]);
    }

    #[test]
    fn files_of_other_types_are_not_treated_as_installed() {
        let pack = InstalledContent {
            content: LocalContent {
                path: PathBuf::from("/game/resourcepacks/a.zip"),
                kind: ContentType::ResourcePack,
                sha1: "aa".to_string(),
                entries: Vec::new(),
            },
            managed: false,
            identified: Some(version("some-pack", Vec::new())),
        };

        let plan = plan(
            Path::new("/game"),
            &[pack],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &Manifest::default(),
        );

        assert_eq!(plan.install.len(), 1);
    }

    #[test]
    fn other_content_types_do_not_block_cleanup() {
        let mut manifest = Manifest::default();
        manifest.dependencies.insert("bb".to_string());

        let pack = InstalledContent {
            content: LocalContent {
                path: PathBuf::from("/game/resourcepacks/unknown.zip"),
                kind: ContentType::ResourcePack,
                sha1: "cc".to_string(),
                entries: Vec::new(),
            },
            managed: false,
            identified: None,
        };

        let plan = plan(
            Path::new("/game"),
            &[installed("/game/mods/stale.jar", "bb", true, true), pack],
            &resolution(vec![version("a", vec![file("a.jar", "aa")])], Vec::new()),
            &manifest,
        );

        assert_eq!(plan.remove, [PathBuf::from("/game/mods/stale.jar")]);
    }

    #[test]
    fn disabled_dependencies_are_not_removed() {
        let mut manifest = Manifest::default();
        manifest.dependencies.insert("bb".to_string());

        let plan = plan(
            Path::new("/game"),
            &[installed("/game/mods/old.jar.disabled", "bb", true, true)],
            &resolution(Vec::new(), Vec::new()),
            &manifest,
        );

        assert!(plan.remove.is_empty());
        assert!(plan.review.is_empty());
    }

    #[test]
    fn missing_download_url_is_reported_without_installing() {
        let mut blocked = file("blocked.jar", "bb");
        blocked.url = None;
        let plan = plan(
            Path::new("/game"),
            &[],
            &resolution(vec![version("a", vec![blocked])], Vec::new()),
            &Manifest::default(),
        );

        assert!(plan.install.is_empty());
        assert_eq!(plan.missing.len(), 1);
        assert!(plan.missing[0].reason.contains("下载地址"));
    }

    #[test]
    fn colliding_file_names_get_a_suffix() {
        let plan = plan(
            Path::new("/game"),
            &[installed("/game/mods/a.jar", "old", false, true)],
            &resolution(
                vec![version("a", vec![file("a.jar", "aabbccdd")])],
                Vec::new(),
            ),
            &Manifest::default(),
        );

        assert_eq!(
            plan.install[0].save_to,
            Path::new("/game/mods/a-aabbccdd.jar")
        );
    }

    #[test]
    fn conflicts_and_suggestions_come_from_the_resolution() {
        let mut resolution = resolution(Vec::new(), Vec::new());
        resolution.conflicts.push(Conflict {
            project: project("a"),
            with: project("b"),
            kind: RelationKind::Incompatible,
        });
        resolution.suggestions.push(Relation {
            project: project("c"),
            version: None,
            kind: RelationKind::Optional,
        });

        let plan = plan(Path::new("/game"), &[], &resolution, &Manifest::default());
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.suggestions.len(), 1);
    }
}
