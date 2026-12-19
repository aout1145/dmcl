//! 本地内容升级检查：查询最新兼容版本、计算目标路径并解析缺失的必需依赖。
//!
//! 单个候选的检查与最终汇总分开，调用方可以把每个候选放进独立任务并行执行，最后再把
//! 结果交给 [`plan_upgrades`] 统一去重、解析依赖并生成升级计划。这里只读取提供方与目录，
//! 不写盘、不读配置。

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};

use crate::model::{IdentifiedVersion, ProjectRef, ProjectSummary, ProjectVersion, VersionSummary};
use crate::provider::Providers;
use crate::resolve::{
    InstalledIndex, ResolvedContent, add_roots_with_dependencies, latest_compatible_version,
};

/// 一个待检查升级的本地内容项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeCandidate {
    pub path: PathBuf,
    pub disabled: bool,
    pub identified: IdentifiedVersion,
    pub summary: Option<ProjectSummary>,
    pub title: String,
}

impl UpgradeCandidate {
    /// 展示用名称：优先项目名，其次本地标题。
    pub fn display_title(&self) -> String {
        display_title(&self.title, self.summary.as_ref())
    }
}

/// 一个待升级的根项目及其原文件 / 新文件位置。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpgradeRoot {
    pub project: ProjectRef,
    pub title: String,
    pub current_version: String,
    pub new_version: String,
    pub summary: ProjectSummary,
    pub old_path: PathBuf,
    pub new_path: PathBuf,
}

/// 单个候选的检查结果；失败原因留给调用方统一汇总。
#[derive(Debug, Clone)]
pub struct CandidateCheck {
    pub title: String,
    pub outcome: Result<Option<CheckedUpgrade>, String>,
}

/// 检查通过且有新版本的根与其完整版本，供后续解析必需依赖。
#[derive(Debug, Clone)]
pub struct CheckedUpgrade {
    pub root: UpgradeRoot,
    pub summary: ProjectSummary,
    pub version: ProjectVersion,
}

/// 一次升级的内容：根项目与需要一并补齐的必需依赖。
#[derive(Debug, Clone)]
pub struct UpgradePlan {
    pub roots: Vec<UpgradeRoot>,
    /// 根项目在前，随后是补齐的依赖。
    pub pending: Vec<ResolvedContent>,
}

impl UpgradePlan {
    fn empty() -> Self {
        Self {
            roots: Vec::new(),
            pending: Vec::new(),
        }
    }

    /// 待安装项的目标路径：根项目用检查阶段算好的路径，依赖落到内容目录。
    pub fn target_path(&self, item: &ResolvedContent, install_dir: &Path) -> Result<PathBuf> {
        if let Some(root) = self
            .roots
            .iter()
            .find(|root| root.project == item.summary.project)
        {
            return Ok(root.new_path.clone());
        }
        let file = item
            .version
            .primary_file()
            .ok_or_else(|| anyhow!("{} 没有可下载的文件", item.summary.name))?;
        let name = safe_file_name(&file.filename)
            .with_context(|| format!("{} 的文件名不合法", item.summary.name))?;
        Ok(install_dir.join(name))
    }

    /// 待下载项的目标路径（与 `pending` 同序）；校验重名、旧文件清理冲突和已有目标。
    pub fn download_targets(&self, install_dir: &Path) -> Result<Vec<PathBuf>> {
        let mut targets = Vec::with_capacity(self.pending.len());
        let mut target_keys = HashSet::new();
        for item in &self.pending {
            let path = self.target_path(item, install_dir)?;
            if !target_keys.insert(path_key(&path)) {
                bail!("升级内容里有多个文件会保存到同一路径：{}", path.display());
            }
            targets.push(path);
        }

        let cleanup_keys: HashSet<String> = self
            .cleanup_paths()
            .iter()
            .map(|path| path_key(path))
            .collect();
        for target in &targets {
            let key = path_key(target);
            if cleanup_keys.contains(&key) {
                bail!("升级目标与待移除的旧文件冲突：{}", target.display());
            }
            if std::fs::symlink_metadata(target).is_ok() {
                let in_place = self
                    .roots
                    .iter()
                    .any(|root| path_key(&root.old_path) == key && path_key(&root.new_path) == key);
                if !in_place {
                    bail!("升级目标已存在：{}", target.display());
                }
            }
        }
        Ok(targets)
    }

    /// 升级成功后需要移除的旧路径；原地覆盖的根和重复项不清理。
    pub fn cleanup_paths(&self) -> Vec<PathBuf> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for root in &self.roots {
            let old_key = path_key(&root.old_path);
            if old_key == path_key(&root.new_path) {
                continue;
            }
            if seen.insert(old_key) {
                out.push(root.old_path.clone());
            }
        }
        out
    }
}

fn path_key(path: &Path) -> String {
    let key = path.to_string_lossy().into_owned();
    #[cfg(any(windows, target_os = "macos"))]
    {
        key.to_lowercase()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        key
    }
}

fn same_project(left: &ProjectRef, left_slug: &str, right: &ProjectRef, right_slug: &str) -> bool {
    left == right || (!left_slug.is_empty() && left_slug == right_slug)
}

/// 一次检查更新的结果：可升级计划与逐项失败原因。
#[derive(Debug, Clone)]
pub struct UpgradeCheck {
    pub plan: UpgradePlan,
    pub checks: usize,
    pub errors: Vec<String>,
}

/// 检查单个候选是否有新版本；没有可在线升级的新版本时返回 `Ok(None)`。
///
/// 失败原因不包含标题前缀，由 [`plan_upgrades`] 统一拼成逐项错误。
pub async fn check_candidate(
    providers: &Providers,
    install_dir: &Path,
    candidate: UpgradeCandidate,
    game_version: Option<&str>,
    loader: Option<&str>,
) -> CandidateCheck {
    let title = candidate.display_title();
    let outcome = inspect_candidate(
        providers,
        install_dir,
        candidate,
        game_version,
        loader,
        None,
    )
    .await
    .map_err(|err| format_error(&err));
    CandidateCheck { title, outcome }
}

/// 用已经查询到的最新兼容版本检查单个候选，避免重复请求版本列表。
pub async fn check_candidate_with_latest(
    providers: &Providers,
    install_dir: &Path,
    candidate: UpgradeCandidate,
    latest: VersionSummary,
) -> CandidateCheck {
    let title = candidate.display_title();
    let outcome = inspect_candidate(providers, install_dir, candidate, None, None, Some(latest))
        .await
        .map_err(|err| format_error(&err));
    CandidateCheck { title, outcome }
}

async fn inspect_candidate(
    providers: &Providers,
    install_dir: &Path,
    candidate: UpgradeCandidate,
    game_version: Option<&str>,
    loader: Option<&str>,
    latest: Option<VersionSummary>,
) -> Result<Option<CheckedUpgrade>> {
    let UpgradeCandidate {
        path,
        disabled,
        identified,
        summary,
        title: local_title,
    } = candidate;
    let project = identified.project.clone();
    let Some(provider) = providers.get(project.provider) else {
        bail!("未注册内容源 {}", project.provider.display_name());
    };
    let latest = match latest {
        Some(latest) => latest,
        None => {
            let Some(latest) =
                latest_compatible_version(provider, &project.id, game_version, loader).await?
            else {
                bail!("没有兼容当前版本的可用版本");
            };
            latest
        }
    };
    if is_same_version(&identified, &latest) {
        return Ok(None);
    }
    let version = provider.version(&project.id, &latest.id).await?;
    let summary = match summary {
        Some(summary) if summary.project == project => summary,
        _ => providers
            .projects(std::slice::from_ref(&project))
            .await
            .remove(&project)
            .ok_or_else(|| anyhow!("无法获取项目信息"))?,
    };
    let Some(file) = version.summary.primary_file() else {
        bail!("没有可下载的文件");
    };
    let file_name = safe_file_name(&file.filename)?;
    let mut target_name = file_name.to_string();
    if disabled {
        target_name.push_str(".disabled");
    }
    let new_path = install_dir.join(target_name);
    let new_version = version_label(&version.summary, file_name);
    let root = UpgradeRoot {
        project,
        title: display_title(&local_title, Some(&summary)),
        current_version: identified.version.unwrap_or_else(|| "未知版本".to_string()),
        new_version,
        summary: summary.clone(),
        old_path: path,
        new_path,
    };
    Ok(Some(CheckedUpgrade {
        root,
        summary,
        version,
    }))
}

/// 汇总各候选的检查结果，去重后解析缺失的必需依赖，生成升级计划。
pub async fn plan_upgrades(
    providers: &Providers,
    installed: &InstalledIndex,
    game_version: Option<&str>,
    loader: Option<&str>,
    outcomes: Vec<CandidateCheck>,
    concurrency: usize,
) -> UpgradeCheck {
    let checks = outcomes.len();
    let mut roots: Vec<UpgradeRoot> = Vec::new();
    let mut resolved = Vec::new();
    let mut errors = Vec::new();

    for outcome in outcomes {
        match outcome.outcome {
            Err(err) => errors.push(format!("{}：{err}", outcome.title)),
            Ok(None) => {}
            Ok(Some(checked)) => {
                let duplicate = roots.iter().any(|root| {
                    same_project(
                        &root.project,
                        &root.summary.slug,
                        &checked.root.project,
                        &checked.root.summary.slug,
                    )
                });
                if duplicate {
                    errors.push(format!("{}：同一项目存在多个文件，已跳过", outcome.title));
                    continue;
                }
                roots.push(checked.root);
                resolved.push((checked.summary, checked.version));
            }
        }
    }

    if resolved.is_empty() {
        return UpgradeCheck {
            plan: UpgradePlan::empty(),
            checks,
            errors,
        };
    }

    let mut pending = Vec::new();
    if let Err(err) = add_roots_with_dependencies(
        providers,
        installed,
        game_version,
        loader,
        &mut pending,
        resolved,
        concurrency,
    )
    .await
    {
        errors.push(format!("解析依赖失败：{}", format_error(&err)));
        return UpgradeCheck {
            plan: UpgradePlan::empty(),
            checks,
            errors,
        };
    }

    UpgradeCheck {
        plan: UpgradePlan { roots, pending },
        checks,
        errors,
    }
}

fn display_title(title: &str, summary: Option<&ProjectSummary>) -> String {
    if let Some(summary) = summary
        && !summary.name.trim().is_empty()
    {
        return summary.name.clone();
    }
    if title.trim().is_empty() {
        "未知内容".to_string()
    } else {
        title.to_string()
    }
}

/// 判断已识别版本与平台返回的最新版本是否为同一版本。
///
/// 优先比较平台版本 id；版本号都存在时也按版本号比较，兼容平台没有独立版本号的情况。
pub fn is_same_version(identified: &IdentifiedVersion, latest: &VersionSummary) -> bool {
    if !identified.id.is_empty() && latest.id == identified.id {
        return true;
    }
    match (&identified.version, &latest.version) {
        (Some(installed), Some(latest)) => {
            let installed = installed.trim();
            let latest = latest.trim();
            !installed.is_empty() && installed == latest
        }
        _ => false,
    }
}

/// 版本展示标签：优先版本号，其次标题，最后回退文件名。
pub fn version_label(version: &VersionSummary, file_name: &str) -> String {
    if let Some(value) = version
        .version
        .as_deref()
        .filter(|value| !value.trim().is_empty())
    {
        value.to_string()
    } else if !version.display_name.trim().is_empty() {
        version.display_name.clone()
    } else {
        file_name.to_string()
    }
}

fn format_error(err: &anyhow::Error) -> String {
    format!("{err:#}")
}

fn safe_file_name(filename: &str) -> Result<&str> {
    let path = Path::new(filename);
    let mut components = path.components();
    match (components.next(), components.next()) {
        (Some(std::path::Component::Normal(name)), None) if !filename.is_empty() => {
            name.to_str().ok_or_else(|| anyhow!("文件名不是有效 UTF-8"))
        }
        _ => bail!("文件名不能包含路径：{filename}"),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Arc;

    use async_trait::async_trait;
    use time::OffsetDateTime;

    use super::*;
    use crate::model::{
        Category, Channel, ContentType, HashKind, LoaderTag, PackageFile, ProviderId, Relation,
        RelationKind, SortTag,
    };
    use crate::provider::{HashMatch, Provider, SearchPage, SearchQuery, VersionFilter};

    struct FakeProvider {
        projects: HashMap<String, ProjectSummary>,
        versions: HashMap<String, Vec<ProjectVersion>>,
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
            Ok(ids
                .iter()
                .filter_map(|id| self.projects.get(id).cloned())
                .collect())
        }

        async fn game_versions(&self, _project: &str) -> Result<Vec<String>> {
            Ok(Vec::new())
        }

        async fn versions(
            &self,
            project: &str,
            filter: &VersionFilter,
        ) -> Result<Vec<VersionSummary>> {
            let mut versions: Vec<VersionSummary> = self
                .versions
                .get(project)
                .into_iter()
                .flatten()
                .map(|version| version.summary.clone())
                .filter(|summary| {
                    filter
                        .channel
                        .is_none_or(|allowed| summary.channel <= allowed)
                        && filter.game_version.as_ref().is_none_or(|wanted| {
                            summary.game_versions.is_empty()
                                || summary.game_versions.iter().any(|value| value == wanted)
                        })
                        && filter.loader.as_ref().is_none_or(|wanted| {
                            summary.loaders.is_empty()
                                || summary
                                    .loaders
                                    .iter()
                                    .any(|loader| loader.id.eq_ignore_ascii_case(wanted))
                        })
                })
                .collect();
            versions.sort_by(|left, right| {
                right
                    .published
                    .cmp(&left.published)
                    .then_with(|| right.id.cmp(&left.id))
            });
            versions.truncate(filter.limit.max(1) as usize);
            Ok(versions)
        }

        async fn version(&self, project: &str, version_id: &str) -> Result<ProjectVersion> {
            self.versions
                .get(project)
                .and_then(|versions| versions.iter().find(|version| version.id == version_id))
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

        async fn categories(&self, _kind: ContentType) -> Result<Vec<Category>> {
            Ok(Vec::new())
        }

        async fn loaders(&self, _kind: ContentType) -> Result<Vec<LoaderTag>> {
            Ok(Vec::new())
        }

        fn sorts(&self) -> Vec<SortTag> {
            Vec::new()
        }

        fn hash_kind(&self) -> HashKind {
            HashKind::Sha1
        }

        async fn identify(&self, _hashes: &[String]) -> Result<Vec<HashMatch>> {
            Ok(Vec::new())
        }
    }

    fn summary(id: &str) -> ProjectSummary {
        ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            slug: id.to_string(),
            page_url: String::new(),
            name: format!("Project {id}"),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        }
    }

    fn day(day: i64) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap()
    }

    fn project_version(
        project: &str,
        id: &str,
        version_number: &str,
        channel: Channel,
        published: OffsetDateTime,
        game_versions: &[&str],
        relations: Vec<Relation>,
    ) -> ProjectVersion {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, project),
            id: id.to_string(),
            version: Some(version_number.to_string()),
            display_name: format!("Version {version_number}"),
            channel,
            published,
            game_versions: game_versions
                .iter()
                .map(|value| value.to_string())
                .collect(),
            loaders: vec![LoaderTag::new("fabric", "Fabric")],
            files: vec![PackageFile {
                filename: format!("{project}-{version_number}.jar"),
                url: Some(format!(
                    "https://example.com/{project}-{version_number}.jar"
                )),
                primary: true,
                size: 1,
                sha1: None,
                sha512: None,
            }],
        }
        .with_relations(relations)
    }

    fn providers(projects: Vec<ProjectSummary>, versions: Vec<ProjectVersion>) -> Providers {
        let project_map = projects
            .into_iter()
            .map(|project| (project.project.id.clone(), project))
            .collect();
        let mut version_map: HashMap<String, Vec<ProjectVersion>> = HashMap::new();
        for version in versions {
            version_map
                .entry(version.project.id.clone())
                .or_default()
                .push(version);
        }
        Providers::new(vec![(
            ProviderId::Modrinth,
            Arc::new(FakeProvider {
                projects: project_map,
                versions: version_map,
            }),
        )])
    }

    fn candidate(
        title: &str,
        project: &str,
        installed_version: &str,
        disabled: bool,
    ) -> UpgradeCandidate {
        UpgradeCandidate {
            path: PathBuf::from(format!("{title}.jar")),
            disabled,
            identified: IdentifiedVersion {
                project: ProjectRef::new(ProviderId::Modrinth, project),
                id: format!("{project}-{installed_version}"),
                version: Some(installed_version.to_string()),
            },
            summary: Some(summary(project)),
            title: title.to_string(),
        }
    }

    fn missing_mods_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "dmcl-content-upgrade-{label}-missing-{}",
            std::process::id()
        ))
    }

    async fn check_all(
        providers: &Providers,
        kind: ContentType,
        install_dir: &Path,
        candidates: Vec<UpgradeCandidate>,
        game_version: Option<&str>,
        loader: Option<&str>,
    ) -> UpgradeCheck {
        let installed = InstalledIndex::scan(providers, install_dir, kind)
            .await
            .expect("扫描已装内容");
        let mut outcomes = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            outcomes.push(
                check_candidate(providers, install_dir, candidate, game_version, loader).await,
            );
        }
        plan_upgrades(providers, &installed, game_version, loader, outcomes, 8).await
    }

    #[test]
    fn same_version_matches_file_id_without_version_numbers() {
        let identified = IdentifiedVersion {
            project: ProjectRef::new(ProviderId::CurseForge, "7"),
            id: "42".to_string(),
            version: None,
        };
        let mut latest = project_version(
            "7",
            "42",
            "",
            Channel::Release,
            day(1),
            &["1.21.1"],
            Vec::new(),
        )
        .summary;
        latest.version = None;
        let mut newer = project_version(
            "7",
            "43",
            "",
            Channel::Release,
            day(2),
            &["1.21.1"],
            Vec::new(),
        )
        .summary;
        newer.version = None;

        assert!(is_same_version(&identified, &latest));
        assert!(!is_same_version(&identified, &newer));
    }

    #[tokio::test]
    async fn check_candidate_with_latest_uses_provided_version() {
        let version = project_version(
            "a",
            "a-2",
            "2.0",
            Channel::Release,
            day(2),
            &["1.21.1"],
            Vec::new(),
        );
        let providers = providers(vec![summary("a")], vec![version.clone()]);
        let install_dir = missing_mods_dir("cached-latest");
        let check = check_candidate_with_latest(
            &providers,
            &install_dir,
            candidate("a", "a", "1.0", false),
            version.summary,
        )
        .await;

        let checked = check.outcome.unwrap().unwrap();
        assert_eq!(checked.root.new_version, "2.0");
        assert_eq!(checked.root.current_version, "1.0");
    }

    #[tokio::test]
    async fn check_upgrades_skips_latest_version() {
        let providers = providers(
            vec![summary("a")],
            vec![project_version(
                "a",
                "a-2",
                "2.0",
                Channel::Release,
                day(2),
                &["1.21.1"],
                Vec::new(),
            )],
        );
        let install_dir = missing_mods_dir("latest");
        let check = check_all(
            &providers,
            ContentType::Mod,
            &install_dir,
            vec![candidate("a", "a", "2.0", false)],
            Some("1.21.1"),
            Some("fabric"),
        )
        .await;

        assert!(check.plan.roots.is_empty());
        assert!(check.errors.is_empty());
        assert_eq!(check.checks, 1);
    }

    #[tokio::test]
    async fn disabled_root_upgrade_keeps_disabled_suffix() {
        let install_dir = missing_mods_dir("disabled");
        let providers = providers(
            vec![summary("a")],
            vec![project_version(
                "a",
                "a-2",
                "2.0",
                Channel::Release,
                day(2),
                &["1.21.1"],
                Vec::new(),
            )],
        );
        let check = check_all(
            &providers,
            ContentType::Mod,
            &install_dir,
            vec![candidate("a", "a", "1.0", true)],
            Some("1.21.1"),
            Some("fabric"),
        )
        .await;

        assert!(check.errors.is_empty());
        assert_eq!(check.plan.roots.len(), 1);
        let root = &check.plan.roots[0];
        assert_eq!(root.current_version, "1.0");
        assert_eq!(root.new_version, "2.0");
        assert_eq!(root.new_path, install_dir.join("a-2.0.jar.disabled"));
        assert_eq!(check.plan.pending.len(), 1);
        assert_eq!(
            check
                .plan
                .target_path(&check.plan.pending[0], &install_dir)
                .unwrap(),
            root.new_path
        );
    }

    #[tokio::test]
    async fn check_upgrades_adds_missing_required_dependency() {
        let install_dir = missing_mods_dir("deps");
        let relation = Relation {
            project: ProjectRef::new(ProviderId::Modrinth, "dep"),
            version: None,
            kind: RelationKind::Required,
        };
        let providers = providers(
            vec![summary("a"), summary("dep")],
            vec![
                project_version(
                    "a",
                    "a-2",
                    "2.0",
                    Channel::Release,
                    day(2),
                    &["1.21.1"],
                    vec![relation],
                ),
                project_version(
                    "dep",
                    "dep-1",
                    "1.0",
                    Channel::Release,
                    day(1),
                    &["1.21.1"],
                    Vec::new(),
                ),
            ],
        );
        let check = check_all(
            &providers,
            ContentType::Mod,
            &install_dir,
            vec![candidate("a", "a", "1.0", false)],
            Some("1.21.1"),
            Some("fabric"),
        )
        .await;

        assert!(check.errors.is_empty());
        assert_eq!(check.plan.roots.len(), 1);
        let pending: Vec<&str> = check
            .plan
            .pending
            .iter()
            .map(|item| item.summary.project.id.as_str())
            .collect();
        assert_eq!(pending, ["a", "dep"]);
        assert_eq!(
            check
                .plan
                .target_path(&check.plan.pending[0], &install_dir)
                .unwrap(),
            install_dir.join("a-2.0.jar")
        );
        assert_eq!(
            check
                .plan
                .target_path(&check.plan.pending[1], &install_dir)
                .unwrap(),
            install_dir.join("dep-1.0.jar")
        );
    }

    #[tokio::test]
    async fn check_upgrades_reports_incompatible_version() {
        let providers = providers(
            vec![summary("a")],
            vec![project_version(
                "a",
                "a-2",
                "2.0",
                Channel::Release,
                day(2),
                &["1.21.1"],
                Vec::new(),
            )],
        );
        let install_dir = missing_mods_dir("incompatible");
        let check = check_all(
            &providers,
            ContentType::Mod,
            &install_dir,
            vec![candidate("a", "a", "1.0", false)],
            Some("1.20.1"),
            Some("fabric"),
        )
        .await;

        assert!(check.plan.roots.is_empty());
        assert_eq!(check.errors.len(), 1);
        assert!(check.errors[0].contains("没有兼容当前版本的可用版本"));
    }

    fn resolved_with_file(project: &str, filename: &str) -> ResolvedContent {
        let mut version = project_version(
            project,
            "v",
            "2.0",
            Channel::Release,
            day(2),
            &["1.21.1"],
            Vec::new(),
        )
        .summary;
        version.files = vec![PackageFile {
            filename: filename.to_string(),
            url: Some(format!("https://example.com/{filename}")),
            primary: true,
            size: 1,
            sha1: None,
            sha512: None,
        }];
        ResolvedContent {
            summary: summary(project),
            version,
        }
    }

    fn root(project: &str, old_path: PathBuf, new_path: PathBuf) -> UpgradeRoot {
        UpgradeRoot {
            project: ProjectRef::new(ProviderId::Modrinth, project),
            title: format!("Project {project}"),
            current_version: "1.0".to_string(),
            new_version: "2.0".to_string(),
            summary: summary(project),
            old_path,
            new_path,
        }
    }

    #[test]
    fn download_targets_reject_cleanup_collision() {
        let install_dir =
            std::env::temp_dir().join(format!("dmcl-upgrade-collision-{}", std::process::id()));
        let plan = UpgradePlan {
            roots: vec![
                root(
                    "a",
                    install_dir.join("a-old.jar"),
                    install_dir.join("b-new.jar"),
                ),
                root(
                    "b",
                    install_dir.join("b-new.jar"),
                    install_dir.join("b-newer.jar"),
                ),
            ],
            pending: vec![
                resolved_with_file("a", "b-new.jar"),
                resolved_with_file("b", "b-newer.jar"),
            ],
        };
        let err = plan.download_targets(&install_dir).unwrap_err().to_string();
        assert!(err.contains("旧文件冲突"), "{err}");
    }

    #[test]
    fn download_targets_reject_existing_unrelated_file() {
        let install_dir =
            std::env::temp_dir().join(format!("dmcl-upgrade-existing-{}", std::process::id()));
        std::fs::create_dir_all(&install_dir).unwrap();
        std::fs::write(install_dir.join("dep-1.0.jar"), b"existing").unwrap();
        let plan = UpgradePlan {
            roots: Vec::new(),
            pending: vec![resolved_with_file("dep", "dep-1.0.jar")],
        };
        let err = plan.download_targets(&install_dir).unwrap_err().to_string();
        assert!(err.contains("目标已存在"), "{err}");
        let _ = std::fs::remove_dir_all(&install_dir);
    }

    #[test]
    fn download_targets_allow_in_place_root_and_skip_cleanup() {
        let install_dir =
            std::env::temp_dir().join(format!("dmcl-upgrade-inplace-{}", std::process::id()));
        std::fs::create_dir_all(&install_dir).unwrap();
        let path = install_dir.join("a.jar");
        std::fs::write(&path, b"old").unwrap();
        let plan = UpgradePlan {
            roots: vec![root("a", path.clone(), path.clone())],
            pending: vec![resolved_with_file("a", "a.jar")],
        };
        assert_eq!(plan.cleanup_paths(), Vec::<PathBuf>::new());
        assert_eq!(plan.download_targets(&install_dir).unwrap(), vec![path]);
        let _ = std::fs::remove_dir_all(&install_dir);
    }

    #[tokio::test]
    async fn duplicates_matched_by_slug_are_skipped() {
        let a_summary = summary("a");
        let b_summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "b"),
            slug: a_summary.slug.clone(),
            ..summary("b")
        };
        let a_v = project_version(
            "a",
            "a-2",
            "2.0",
            Channel::Release,
            day(2),
            &["1.21.1"],
            Vec::new(),
        );
        let b_v = project_version(
            "b",
            "b-2",
            "2.0",
            Channel::Release,
            day(2),
            &["1.21.1"],
            Vec::new(),
        );
        let providers = providers(
            vec![a_summary.clone(), b_summary.clone()],
            vec![a_v.clone(), b_v.clone()],
        );
        let installed =
            InstalledIndex::scan(&providers, &missing_mods_dir("slug"), ContentType::Mod)
                .await
                .unwrap();
        let outcomes = vec![
            check_candidate(
                &providers,
                &missing_mods_dir("slug"),
                UpgradeCandidate {
                    path: PathBuf::from("a.jar"),
                    disabled: false,
                    identified: IdentifiedVersion {
                        project: a_summary.project.clone(),
                        id: "a-old".to_string(),
                        version: Some("1.0".to_string()),
                    },
                    summary: Some(a_summary),
                    title: "a".to_string(),
                },
                Some("1.21.1"),
                Some("fabric"),
            )
            .await,
            check_candidate(
                &providers,
                &missing_mods_dir("slug"),
                UpgradeCandidate {
                    path: PathBuf::from("b.jar"),
                    disabled: false,
                    identified: IdentifiedVersion {
                        project: b_summary.project.clone(),
                        id: "b-old".to_string(),
                        version: Some("1.0".to_string()),
                    },
                    summary: Some(b_summary),
                    title: "b".to_string(),
                },
                Some("1.21.1"),
                Some("fabric"),
            )
            .await,
        ];
        let check = plan_upgrades(
            &providers,
            &installed,
            Some("1.21.1"),
            Some("fabric"),
            outcomes,
            8,
        )
        .await;
        assert_eq!(check.plan.roots.len(), 1);
        assert_eq!(check.errors.len(), 1);
        assert!(check.errors[0].contains("同一项目存在多个文件"));
    }

    #[tokio::test]
    async fn duplicate_project_candidate_is_skipped() {
        let providers = providers(
            vec![summary("a")],
            vec![project_version(
                "a",
                "a-2",
                "2.0",
                Channel::Release,
                day(2),
                &["1.21.1"],
                Vec::new(),
            )],
        );
        let install_dir = missing_mods_dir("duplicate");
        let check = check_all(
            &providers,
            ContentType::Mod,
            &install_dir,
            vec![
                candidate("a", "a", "1.0", false),
                candidate("a-copy", "a", "1.0", false),
            ],
            Some("1.21.1"),
            Some("fabric"),
        )
        .await;

        assert_eq!(check.plan.roots.len(), 1);
        assert_eq!(check.errors.len(), 1);
        assert!(check.errors[0].contains("同一项目存在多个文件"));
    }
}
