use std::path::PathBuf;

use time::OffsetDateTime;

use super::*;
use crate::model::{ProjectRef, ProjectVersion, VersionSummary};

fn version(id: &str, published: i64) -> ProjectVersion {
    ProjectVersion {
        summary: VersionSummary {
            project: ProjectRef::new(crate::model::ProviderId::Modrinth, id),
            id: id.to_string(),
            version: Some(id.to_string()),
            display_name: id.to_string(),
            channel: crate::model::Channel::Release,
            published: OffsetDateTime::from_unix_timestamp(published).unwrap(),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
        },
        relations: Vec::new(),
    }
}

fn installed_file(path: &str, published: Option<i64>) -> InstalledFile {
    InstalledFile {
        project: ProjectRef::new(crate::model::ProviderId::Modrinth, "a"),
        path: PathBuf::from(path),
        disabled: false,
        sha1: String::new(),
        version_id: "old".to_string(),
        version_label: Some("1.0".to_string()),
        published: published.map(|value| OffsetDateTime::from_unix_timestamp(value).unwrap()),
    }
}

#[test]
fn action_classifies_new_upgrade_downgrade_and_multi_file_replace() {
    let mut current = CurrentState::default();
    let target = version("a", 200);
    assert_eq!(current.action("a", &target), Some(ChangeAction::New));

    current.projects.insert(
        "a".to_string(),
        Installed {
            summary: None,
            files: vec![installed_file("/mods/a-old.jar", Some(100))],
        },
    );
    // 版本 id 不同且发布时间更新。
    assert_eq!(current.action("a", &target), Some(ChangeAction::Upgrade));
    let older = version("a", 50);
    assert_eq!(current.action("a", &older), Some(ChangeAction::Downgrade));

    current
        .projects
        .get_mut("a")
        .unwrap()
        .files
        .push(installed_file("/mods/a-old2.jar", Some(100)));
    assert_eq!(current.action("a", &target), Some(ChangeAction::Replace));

    // 不同平台相同版本，即使发布时间略有差异也视为同一版本。
    let mut cross = version("a", 205);
    cross.summary.project = ProjectRef::new(crate::model::ProviderId::CurseForge, "cf-a");
    cross.summary.version = None;
    cross.summary.display_name = "[NeoForge 1.21] v1.0".to_string();
    cross.summary.files.push(crate::model::PackageFile {
        filename: "a-1.0.jar".to_string(),
        url: Some("https://example.com/a-1.0.jar".to_string()),
        primary: true,
        size: 1,
        sha1: Some("abcdef".to_string()),
        sha512: None,
    });
    let mut current = CurrentState::default();
    current.projects.insert(
        "a".to_string(),
        Installed {
            summary: None,
            files: vec![InstalledFile {
                project: ProjectRef::new(crate::model::ProviderId::Modrinth, "mr-a"),
                path: PathBuf::from("/mods/a.jar"),
                disabled: false,
                sha1: "ABCDEF".to_string(),
                version_id: "mr-v1".to_string(),
                version_label: Some("1.0".to_string()),
                published: Some(OffsetDateTime::from_unix_timestamp(100).unwrap()),
            }],
        },
    );
    assert_eq!(current.action("a", &cross), None);
}

#[test]
fn plan_cleans_old_files_and_rejects_conflicts() {
    let root = std::env::temp_dir().join("dmcl-change-plan-test");
    let mut graph = DesiredGraph::default();
    let mut target = version("a", 200);
    target.summary.files.push(crate::model::PackageFile {
        filename: "a-new.jar".to_string(),
        url: Some("https://example.com/a.jar".to_string()),
        primary: true,
        size: 1,
        sha1: None,
        sha512: None,
    });
    graph.push_node(Node {
        slug: "a".to_string(),
        version: target,
        dependencies: Vec::new(),
    });
    let mut current = CurrentState::default();
    current.projects.insert(
        "a".to_string(),
        Installed {
            summary: None,
            files: vec![
                installed_file("/mods/a-old.jar", Some(100)),
                installed_file("/mods/a-old2.disabled", Some(100)),
            ],
        },
    );
    let plan = ApplyPlan::build(&current, &graph, &root).unwrap();
    assert_eq!(plan.downloads.len(), 1);
    assert_eq!(plan.cleanup.len(), 2);

    current.unknown_paths.push(root.join("a-new.jar"));
    assert!(ApplyPlan::build(&current, &graph, &root).is_err());
}
