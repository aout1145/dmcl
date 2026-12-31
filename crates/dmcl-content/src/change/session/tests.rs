use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use async_trait::async_trait;
use time::OffsetDateTime;

use super::*;
use crate::change::ApplyPlan;
use crate::model::{
    Category, Channel, ContentType, IdentifiedVersion, LoaderTag, PackageFile, ProjectRef,
    ProjectSummary, ProjectVersion, ProviderId, RelationKind, VersionSummary,
};
use crate::provider::{
    Identifier, Provider, ProviderOptions, Providers, SearchPage, SearchQuery, VersionFilter,
};

struct FakeProvider {
    projects: Vec<ProjectSummary>,
    versions: Vec<ProjectVersion>,
    identified: HashMap<PathBuf, IdentifiedVersion>,
}

#[async_trait]
impl Provider for FakeProvider {
    async fn search(&self, _query: &SearchQuery) -> Result<SearchPage> {
        Ok(SearchPage {
            items: Vec::new(),
            total: None,
        })
    }

    async fn projects(&self, ids: &[String]) -> Result<Vec<ProjectSummary>> {
        Ok(self
            .projects
            .iter()
            .filter(|project| ids.contains(&project.project.id))
            .cloned()
            .collect())
    }

    async fn game_versions(&self, _project: &str) -> Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn version_summaries(
        &self,
        project: &str,
        filter: &VersionFilter,
    ) -> Result<Vec<VersionSummary>> {
        let mut versions: Vec<VersionSummary> = self
            .versions
            .iter()
            .filter(|version| version.summary.project.id == project)
            .map(|version| version.summary.clone())
            .filter(|summary| {
                filter.game_version.as_ref().is_none_or(|wanted| {
                    summary.game_versions.is_empty()
                        || summary.game_versions.iter().any(|value| value == wanted)
                }) && filter.loader.as_ref().is_none_or(|wanted| {
                    summary.loaders.is_empty()
                        || summary
                            .loaders
                            .iter()
                            .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
                })
            })
            .collect();
        versions.sort_by_key(|version| std::cmp::Reverse(version.published));
        versions.truncate(filter.limit.max(1) as usize);
        Ok(versions)
    }

    async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
        self.versions
            .iter()
            .find(|version| {
                version.summary.project.id == project && version.summary.id == version_id
            })
            .cloned()
            .ok_or_else(|| anyhow!("missing version"))
    }

    fn version_page_url(
        &self,
        _project: &ProjectSummary,
        _version: &VersionSummary,
    ) -> Option<String> {
        None
    }

    async fn options(&self, _kind: ContentType) -> Result<ProviderOptions> {
        Ok(ProviderOptions::default())
    }
}

#[async_trait]
impl Identifier for FakeProvider {
    async fn identify(&self, paths: &[PathBuf]) -> Result<HashMap<PathBuf, IdentifiedVersion>> {
        Ok(paths
            .iter()
            .filter_map(|path| {
                self.identified
                    .get(path)
                    .map(|version| (path.clone(), version.clone()))
            })
            .collect())
    }
}

fn summary(provider: ProviderId, id: &str, slug: &str, name: &str) -> ProjectSummary {
    ProjectSummary {
        project: ProjectRef::new(provider, id),
        slug: slug.to_string(),
        page_url: format!("https://example.com/{slug}"),
        name: name.to_string(),
        description: String::new(),
        categories: Vec::<Category>::new(),
        loaders: vec![LoaderTag::new("fabric", "Fabric")],
        icon_url: None,
        kind: ContentType::Mod,
        downloads: 0,
    }
}

fn full_version(
    project: &ProjectRef,
    version_id: &str,
    published: i64,
    filename: &str,
    relations: Vec<Relation>,
) -> ProjectVersion {
    ProjectVersion {
        summary: VersionSummary {
            project: project.clone(),
            id: version_id.to_string(),
            version: Some(version_id.to_string()),
            display_name: format!("Version {version_id}"),
            channel: Channel::Release,
            published: OffsetDateTime::from_unix_timestamp(published).unwrap(),
            game_versions: vec!["1.21.1".to_string()],
            loaders: vec![LoaderTag::new("fabric", "Fabric")],
            files: vec![PackageFile {
                filename: filename.to_string(),
                url: Some(format!("https://example.com/{filename}")),
                primary: true,
                size: 10,
                sha1: None,
                sha512: None,
            }],
        },
        relations,
    }
}

fn make_providers(fake: FakeProvider) -> Providers {
    Providers::from_provider_entries(vec![(ProviderId::Modrinth, Arc::new(fake))])
}

fn temp_dir(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "dmcl-change-session-{label}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn context(providers: Providers, dir: PathBuf) -> ChangeContext {
    ChangeContext {
        providers,
        kind: ContentType::Mod,
        install_dir: dir,
        game_version: Some("1.21.1".to_string()),
        loader: Some("fabric".to_string()),
    }
}

fn root(summary: &ProjectSummary, version: &ProjectVersion) -> ChangeRoot {
    ChangeRoot {
        summary: summary.clone(),
        version: version.summary.clone(),
    }
}

#[tokio::test]
async fn missing_required_dependency_is_added_and_cycle_edge_is_dropped() {
    let dir = temp_dir("cycle");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: None,
            kind: RelationKind::Required,
        }],
    );
    let b1 = full_version(
        &b.project,
        "b-1",
        100,
        "b-1.jar",
        vec![Relation {
            project: a.project.clone(),
            version: None,
            kind: RelationKind::Required,
        }],
    );
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1.clone()],
        identified: HashMap::new(),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();

    assert_eq!(session.graph().nodes.len(), 2);
    let node_a = session.graph().find_node("slug-a").unwrap();
    let node_b = session.graph().find_node("slug-b").unwrap();
    assert_eq!(session.graph().node(node_a).dependencies, [node_b]);
    // b 指向 a 的回边会成环，被丢弃。
    assert!(session.graph().node(node_b).dependencies.is_empty());
}

#[tokio::test]
async fn removal_preview_lists_nodes_trimmed_with_target() {
    let dir = temp_dir("removal-preview");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let c = summary(ProviderId::Modrinth, "c", "slug-c", "C");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: None,
            kind: RelationKind::Required,
        }],
    );
    let b1 = full_version(
        &b.project,
        "b-1",
        100,
        "b-1.jar",
        vec![Relation {
            project: c.project.clone(),
            version: None,
            kind: RelationKind::Required,
        }],
    );
    let c1 = full_version(&c.project, "c-1", 100, "c-1.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone(), c.clone()],
        versions: vec![a2.clone(), b1, c1],
        identified: HashMap::new(),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();
    let removed: Vec<String> = session
        .nodes_removed_with("slug-a")
        .into_iter()
        .map(|node| node.slug)
        .collect();
    assert_eq!(removed, ["slug-b", "slug-c"]);
    let cascade_b: Vec<String> = session
        .nodes_removed_with("slug-b")
        .into_iter()
        .map(|node| node.slug)
        .collect();
    assert_eq!(cascade_b, ["slug-c"]);
}

#[tokio::test]
async fn optional_dependency_waits_in_pending_until_selected_and_returns_after_removal() {
    let dir = temp_dir("optional");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: None,
            kind: RelationKind::Optional,
        }],
    );
    let b1 = full_version(&b.project, "b-1", 100, "b-1.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1.clone()],
        identified: HashMap::new(),
    });
    let mut session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    assert_eq!(session.graph().pending.len(), 1);
    assert_eq!(session.graph().pending[0].slug, "slug-b");

    session.add_candidate(&b.project, "b-1").await.unwrap();
    assert_eq!(session.graph().nodes.len(), 2);
    assert!(session.graph().pending.is_empty());
    let node_a = session.graph().find_node("slug-a").unwrap();
    let node_b = session.graph().find_node("slug-b").unwrap();
    assert_eq!(session.graph().node(node_a).dependencies, [node_b]);

    session.remove_node("slug-b").await.unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    assert_eq!(session.graph().pending.len(), 1);
}

#[tokio::test]
async fn installed_required_dependency_defaults_depend_on_pinning() {
    let dir = temp_dir("installed");
    let installed = dir.join("b-old.jar");
    std::fs::write(&installed, b"old").unwrap();
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let relation_unpinned = Relation {
        project: b.project.clone(),
        version: None,
        kind: RelationKind::Required,
    };
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![relation_unpinned.clone()],
    );
    let b1 = full_version(&b.project, "b-1", 100, "b-old.jar", Vec::new());
    let b2 = full_version(&b.project, "b-2", 300, "b-2.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1.clone(), b2.clone()],
        identified: HashMap::from([(
            installed.clone(),
            IdentifiedVersion {
                project: b.project.clone(),
                id: "b-1".to_string(),
                version: Some("b-1".to_string()),
            },
        )]),
    });
    let mut session =
        ChangeSession::open(context(providers.clone(), dir.clone()), vec![root(&a, &a2)])
            .await
            .unwrap();
    assert!(session.graph().find_node("slug-b").is_none());

    // 用户勾选后才解析并加入。
    session.add_dependency(&relation_unpinned).await.unwrap();
    assert!(session.graph().find_node("slug-b").is_some());

    // 钉住版本且与当前已装不同：默认加入升级节点。
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&installed, b"old").unwrap();
    let pinned = Relation {
        project: b.project.clone(),
        version: Some("b-2".to_string()),
        kind: RelationKind::Required,
    };
    let a3 = full_version(&a.project, "a-3", 300, "a-3.jar", vec![pinned]);
    let mut fake = FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a3.clone(), b1, b2],
        identified: HashMap::new(),
    };
    fake.identified.insert(
        installed,
        IdentifiedVersion {
            project: b.project.clone(),
            id: "b-1".to_string(),
            version: Some("b-1".to_string()),
        },
    );
    let providers = make_providers(fake);
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a3)])
        .await
        .unwrap();
    let node_b = session.graph().find_node("slug-b").unwrap();
    assert_eq!(session.graph().node(node_b).version.summary.id, "b-2");
    assert_eq!(
        session.action(session.graph().node(node_b)),
        Some(ChangeAction::Upgrade)
    );
}

#[tokio::test]
async fn pinned_dependency_version_lookup_error_is_not_replaced_with_latest() {
    let dir = temp_dir("pinned-error");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: Some("missing-version".to_string()),
            kind: RelationKind::Required,
        }],
    );
    let b1 = full_version(&b.project, "b-1", 100, "b-1.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1],
        identified: HashMap::new(),
    });
    let err = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("获取版本信息失败：missing-version"));
}

#[tokio::test]
async fn same_slug_cross_platform_roots_merge_and_newer_version_wins() {
    let dir = temp_dir("cross-platform");
    let m = summary(ProviderId::Modrinth, "m", "shared", "Same");
    let c = summary(ProviderId::CurseForge, "c", "shared", "Same");
    let m1 = full_version(&m.project, "m-1", 100, "m-1.jar", Vec::new());
    let c1 = full_version(&c.project, "c-1", 200, "c-1.jar", Vec::new());
    let providers = Providers::from_provider_entries(vec![
        (
            ProviderId::Modrinth,
            Arc::new(FakeProvider {
                projects: vec![m.clone()],
                versions: vec![m1.clone()],
                identified: HashMap::new(),
            }),
        ),
        (
            ProviderId::CurseForge,
            Arc::new(FakeProvider {
                projects: vec![c.clone()],
                versions: vec![c1.clone()],
                identified: HashMap::new(),
            }),
        ),
    ]);
    let session = ChangeSession::open(context(providers, dir), vec![root(&m, &m1), root(&c, &c1)])
        .await
        .unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    assert_eq!(session.graph().roots.len(), 1);
    let node = &session.graph().nodes[0];
    assert_eq!(
        node.version.summary.project.provider,
        ProviderId::CurseForge
    );
    assert_eq!(node.version.summary.id, "c-1");
}

#[tokio::test]
async fn same_cross_platform_version_keeps_existing_platform_even_with_later_publish_time() {
    let dir = temp_dir("cross-platform-same-version");
    let m = summary(ProviderId::Modrinth, "m", "shared", "Same");
    let c = summary(ProviderId::CurseForge, "c", "shared", "Same");
    let mut m1 = full_version(&m.project, "m-1", 100, "same-1.2.0.jar", Vec::new());
    let mut c1 = full_version(&c.project, "c-1", 200, "same-1.2.0.jar", Vec::new());
    m1.summary.version = Some("1.2.0+neoforge".to_string());
    m1.summary.display_name = "1.2.0+neoforge".to_string();
    c1.summary.version = None;
    c1.summary.display_name = "[NeoForge 1.21] v1.2.0".to_string();
    m1.summary.files[0].sha1 = Some("deadbeef".to_string());
    c1.summary.files[0].sha1 = Some("deadbeef".to_string());
    let providers = Providers::from_provider_entries(vec![
        (
            ProviderId::Modrinth,
            Arc::new(FakeProvider {
                projects: vec![m.clone()],
                versions: vec![m1.clone()],
                identified: HashMap::new(),
            }),
        ),
        (
            ProviderId::CurseForge,
            Arc::new(FakeProvider {
                projects: vec![c.clone()],
                versions: vec![c1.clone()],
                identified: HashMap::new(),
            }),
        ),
    ]);
    let session = ChangeSession::open(context(providers, dir), vec![root(&m, &m1), root(&c, &c1)])
        .await
        .unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    let node = &session.graph().nodes[0];
    assert_eq!(node.version.summary.project.provider, ProviderId::Modrinth);
    assert_eq!(node.version.summary.id, "m-1");
}

#[tokio::test]
async fn root_update_stays_selected_when_another_root_requires_it() {
    let dir = temp_dir("root-dependency");
    let installed = dir.join("b-old.jar");
    std::fs::write(&installed, b"old").unwrap();
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: None,
            kind: RelationKind::Required,
        }],
    );
    let b1 = full_version(&b.project, "b-1", 100, "b-old.jar", Vec::new());
    let b2 = full_version(&b.project, "b-2", 300, "b-2.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1, b2.clone()],
        identified: HashMap::from([(
            installed,
            IdentifiedVersion {
                project: b.project.clone(),
                id: "b-1".to_string(),
                version: Some("b-1".to_string()),
            },
        )]),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2), root(&b, &b2)])
        .await
        .unwrap();
    let node_a = session.graph().find_node("slug-a").unwrap();
    let node_b = session.graph().find_node("slug-b").unwrap();
    assert!(session.graph().is_root(node_b));
    assert_eq!(session.graph().node(node_a).dependencies, [node_b]);
    assert_eq!(
        session.action(session.graph().node(node_b)),
        Some(ChangeAction::Upgrade)
    );
}

#[tokio::test]
async fn installed_optional_dependency_matching_current_version_is_not_pending() {
    let dir = temp_dir("optional-current");
    let installed = dir.join("b-current.jar");
    std::fs::write(&installed, b"current").unwrap();
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![Relation {
            project: b.project.clone(),
            version: None,
            kind: RelationKind::Optional,
        }],
    );
    let b1 = full_version(&b.project, "b-1", 100, "b-current.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1],
        identified: HashMap::from([(
            installed,
            IdentifiedVersion {
                project: b.project.clone(),
                id: "b-1".to_string(),
                version: Some("b-1".to_string()),
            },
        )]),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();
    assert!(session.graph().pending.is_empty());
}

#[tokio::test]
async fn installed_required_dependency_same_as_latest_is_resolved_but_not_added() {
    let dir = temp_dir("required-same-latest");
    let installed = dir.join("b-1.jar");
    std::fs::write(&installed, b"same").unwrap();
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let relation = Relation {
        project: b.project.clone(),
        version: None,
        kind: RelationKind::Required,
    };
    let a2 = full_version(&a.project, "a-2", 200, "a-2.jar", vec![relation.clone()]);
    let b1 = full_version(&b.project, "b-1", 100, "b-1.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone()],
        versions: vec![a2.clone(), b1.clone()],
        identified: HashMap::from([(
            installed,
            IdentifiedVersion {
                project: b.project.clone(),
                id: "b-1".to_string(),
                version: Some("b-1".to_string()),
            },
        )]),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();
    assert!(session.graph().find_node("slug-b").is_none());
    let target = session.resolved_relation_target(&relation).unwrap();
    assert_eq!(target.summary.id, "b-1");
    assert_eq!(session.current().action("slug-b", target), None);
}

#[tokio::test]
async fn dependency_without_compatible_version_is_marked_unavailable() {
    let dir = temp_dir("no-compatible-dependency");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let b = summary(ProviderId::Modrinth, "b", "slug-b", "B");
    let c = summary(ProviderId::Modrinth, "c", "slug-c", "C");
    let required = Relation {
        project: b.project.clone(),
        version: None,
        kind: RelationKind::Required,
    };
    let optional = Relation {
        project: c.project.clone(),
        version: None,
        kind: RelationKind::Optional,
    };
    let a2 = full_version(
        &a.project,
        "a-2",
        200,
        "a-2.jar",
        vec![required.clone(), optional.clone()],
    );
    let mut b_old = full_version(&b.project, "b-1", 100, "b-1.jar", Vec::new());
    b_old.summary.game_versions = vec!["1.20.1".to_string()];
    let mut c_old = full_version(&c.project, "c-1", 100, "c-1.jar", Vec::new());
    c_old.summary.game_versions = vec!["1.20.1".to_string()];
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone(), b.clone(), c.clone()],
        versions: vec![a2.clone(), b_old, c_old],
        identified: HashMap::new(),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a2)])
        .await
        .unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    assert!(session.graph().pending.is_empty());
    assert!(session.relation_has_no_compatible(&required));
    assert!(session.relation_has_no_compatible(&optional));
}

#[tokio::test]
async fn incompatible_root_does_not_resolve_dependencies() {
    let dir = temp_dir("incompatible-root");
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let mut a_old = full_version(
        &a.project,
        "a-1",
        100,
        "a-1.jar",
        vec![
            Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "missing-required"),
                version: None,
                kind: RelationKind::Required,
            },
            Relation {
                project: ProjectRef::new(ProviderId::Modrinth, "missing-optional"),
                version: None,
                kind: RelationKind::Optional,
            },
        ],
    );
    a_old.summary.game_versions = vec!["1.20.1".to_string()];
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone()],
        versions: vec![a_old.clone()],
        identified: HashMap::new(),
    });
    let session = ChangeSession::open(context(providers, dir), vec![root(&a, &a_old)])
        .await
        .unwrap();
    assert_eq!(session.graph().nodes.len(), 1);
    assert!(
        session
            .graph()
            .node(session.graph().roots[0])
            .dependencies
            .is_empty()
    );
    assert!(session.graph().pending.is_empty());
}

#[tokio::test]
async fn plan_preserves_disabled_suffix_for_replaced_content() {
    let dir = temp_dir("disabled");
    let old = dir.join("a-old.jar.disabled");
    std::fs::write(&old, b"old").unwrap();
    let a = summary(ProviderId::Modrinth, "a", "slug-a", "A");
    let old_version = full_version(&a.project, "a-old", 100, "a-old.jar", Vec::new());
    let new_version = full_version(&a.project, "a-new", 200, "a-new.jar", Vec::new());
    let providers = make_providers(FakeProvider {
        projects: vec![a.clone()],
        versions: vec![old_version, new_version.clone()],
        identified: HashMap::from([(
            old.clone(),
            IdentifiedVersion {
                project: a.project.clone(),
                id: "a-old".to_string(),
                version: Some("a-old".to_string()),
            },
        )]),
    });
    let session = ChangeSession::open(
        context(providers, dir.clone()),
        vec![root(&a, &new_version)],
    )
    .await
    .unwrap();
    let node = &session.graph().nodes[0];
    assert_eq!(session.action(node), Some(ChangeAction::Upgrade));
    let plan = ApplyPlan::build(session.current(), session.graph(), &dir).unwrap();
    assert_eq!(plan.downloads.len(), 1);
    assert_eq!(plan.downloads[0].1, dir.join("a-new.jar.disabled"));
    assert_eq!(plan.cleanup, vec![old]);
}
