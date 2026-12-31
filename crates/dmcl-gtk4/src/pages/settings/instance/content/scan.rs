//! 本地内容扫描与监听：构造列表行、按哈希识别版本并维护重扫状态。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use dmcl_cache::FILE_HASH_CACHE;
use dmcl_content::{
    ContentType, IdentifiedVersion, InstalledContent, LocalContent, ProjectRef, ProjectSummary,
    ProviderId, Providers,
};
use dmcl_watch::{Event, WatchSpec, WatchTarget, Watcher};

use crate::pages::download::content::{content_icon_name, event_changes_content};
use crate::widgets::content_list::{ContentListEntry, ContentListItem};

/// 内容目录的事件通常一串到达，合并成一次重新扫描。
const RELOAD_DELAY: Duration = Duration::from_millis(200);

/// 一次扫描的结果，行已经按展示顺序排好。
#[derive(Debug)]
pub(crate) struct Rows {
    items: Vec<ContentListEntry>,
    infos: Vec<RowInfo>,
}

/// 一行的本地文件信息，供详情展示、禁用 / 启用与升级使用。
#[derive(Debug, Clone)]
pub(super) struct RowInfo {
    pub(super) path: PathBuf,
    pub(super) disabled: bool,
    /// 各平台的在线识别结果，按提供方注册顺序排列。
    pub(super) identified: Vec<IdentifiedVersion>,
    /// 首个识别结果对应的项目摘要，供升级候选与默认展示使用。
    pub(super) summary: Option<ProjectSummary>,
    pub(super) title: String,
    pub(super) version: Option<String>,
    pub(super) description: String,
    pub(super) icon: Option<Vec<u8>>,
    pub(super) icon_url: Option<String>,
    pub(super) links: Vec<PlatformLink>,
}

/// 详情对话框里展示的一个平台项目页链接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlatformLink {
    pub(crate) provider: ProviderId,
    pub(crate) url: String,
}

/// 本地内容库：持有当前行数据、扫描代次、目录监听与重扫状态。
pub(super) struct ContentLibrary {
    content_dir: PathBuf,
    kind: ContentType,
    rows: Vec<RowInfo>,
    /// 首次扫描还没完成；列表为空时用它显示载入状态。
    loading: bool,
    /// 页面当前是否显示；隐藏时忽略后台触发的重扫。
    visible: bool,
    /// 内容目录在隐藏或流程占用期间变过，空闲时重新扫描。
    stale: bool,
    error: Option<String>,
    generation: u64,
    /// 当前是否已有扫描在进行；结果按 generation 丢弃。
    scanning: bool,
}

impl ContentLibrary {
    pub(super) fn new(content_dir: PathBuf, kind: ContentType) -> Self {
        Self {
            content_dir,
            kind,
            rows: Vec::new(),
            loading: true,
            visible: false,
            stale: true,
            error: None,
            generation: 0,
            scanning: false,
        }
    }

    pub(super) fn rows(&self) -> &[RowInfo] {
        &self.rows
    }

    pub(super) fn row(&self, index: usize) -> Option<&RowInfo> {
        self.rows.get(index)
    }

    pub(super) fn row_by_path(&self, path: &Path) -> Option<&RowInfo> {
        self.rows.iter().find(|row| row.path == path)
    }

    pub(super) fn row_index_by_path(&self, path: &Path) -> Option<usize> {
        self.rows.iter().position(|row| row.path == path)
    }

    pub(super) fn loading(&self) -> bool {
        self.loading
    }

    pub(super) fn has_items(&self) -> bool {
        !self.rows.is_empty()
    }

    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(super) fn set_visible(&mut self, visible: bool) {
        self.visible = visible;
    }

    pub(super) fn mark_stale(&mut self) {
        self.stale = true;
    }

    pub(super) fn wants_reload(&self, blocked: bool) -> bool {
        self.stale && self.visible && !blocked && !self.scanning
    }

    /// 切换目标内容目录；旧目录的扫描结果会因代次变化被丢弃。
    pub(super) fn set_content_dir(&mut self, content_dir: PathBuf) {
        if content_dir == self.content_dir {
            return;
        }
        self.content_dir = content_dir;
        self.generation += 1;
        self.scanning = false;
        self.stale = true;
    }

    /// 开始一次扫描：作废旧结果并返回后台扫描所需的快照。
    pub(super) fn begin_reload(&mut self, providers: Arc<Providers>) -> Option<ScanRequest> {
        if self.scanning {
            return None;
        }
        self.stale = false;
        self.generation += 1;
        self.scanning = true;
        self.loading = true;
        self.error = None;
        Some(ScanRequest {
            generation: self.generation,
            content_dir: self.content_dir.clone(),
            kind: self.kind,
            providers,
        })
    }

    /// 处理后台扫描结果；新结果返回需要交给列表的行，过期代次直接丢弃。
    pub(super) fn handle_loaded(
        &mut self,
        generation: u64,
        result: Result<Rows, String>,
    ) -> Option<Vec<ContentListEntry>> {
        if generation != self.generation {
            return None;
        }
        self.scanning = false;
        self.loading = false;
        match result {
            Ok(rows) => {
                let Rows { items, infos } = rows;
                self.error = None;
                self.rows = infos;
                Some(items)
            }
            // StatusPage 的描述按 Pango 标记解析，错误里的路径可能含 `&`。
            Err(err) => {
                self.stale = false;
                self.error = Some(relm4::gtk::glib::markup_escape_text(&err).to_string());
                None
            }
        }
    }
}

/// 一次扫描快照；在后台命令里执行。
pub(super) struct ScanRequest {
    generation: u64,
    content_dir: PathBuf,
    kind: ContentType,
    providers: Arc<Providers>,
}

impl ScanRequest {
    pub(super) async fn run(self) -> (u64, Result<Rows, String>) {
        let Self {
            generation,
            content_dir,
            kind,
            providers,
        } = self;
        // 哈希识别和项目摘要在载入阶段一次取完；列表出现时名称、描述和版本已是最终值，
        // 只有图标随后按可视范围补。重复请求由 `dmcl-mirror::Source` 的响应缓存复用。
        let contents = match LocalContent::scan(&content_dir, kind).await {
            Ok(contents) => contents,
            Err(err) => return (generation, Err(format!("{err:#}"))),
        };
        let paths: Vec<PathBuf> = contents
            .iter()
            .filter(|content| !content.sha1.is_empty())
            .map(|content| content.path.clone())
            .collect();
        let mut identified = providers.identify(&providers.ids(), &paths).await;
        let installed: Vec<InstalledContent> = contents
            .into_iter()
            .map(|content| {
                let identified = if content.sha1.is_empty() {
                    Vec::new()
                } else {
                    identified.remove(&content.path).unwrap_or_default()
                };
                InstalledContent {
                    content,
                    identified,
                }
            })
            .collect();
        let mut missing_projects = Vec::new();
        for item in &installed {
            for version in &item.identified {
                if !missing_projects.contains(&version.project) {
                    missing_projects.push(version.project.clone());
                }
            }
        }
        let summaries = match providers.projects(&missing_projects).await {
            Ok(summaries) => summaries,
            Err(err) => return (generation, Err(format!("{err:#}"))),
        };

        let mut entries = Vec::with_capacity(installed.len());
        let mut infos = Vec::with_capacity(installed.len());
        for item in installed {
            let primary = item.identified.first();
            let summary = primary
                .and_then(|version| summaries.get(&version.project))
                .cloned();
            let version = primary.and_then(|version| version.version.clone());
            let entry =
                ContentEntry::from_content(&item.content, summary.as_ref(), version.as_deref());
            let links = platform_links(&item.identified, &summaries);
            infos.push(RowInfo {
                path: item.content.path.clone(),
                disabled: item.content.disabled(),
                identified: item.identified,
                summary,
                title: entry.title.clone(),
                version: entry.version.clone(),
                description: entry.description.clone(),
                icon: entry.icon.clone(),
                icon_url: entry.icon_url.clone(),
                links,
            });
            entries.push(entry);
        }

        let result = decode_entries(entries)
            .await
            .map(|items| Rows { items, infos });
        (generation, result)
    }
}

/// 一个内容文件整理后的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ContentEntry {
    title: String,
    /// 本地元数据声明的版本；没有时用在线识别结果。
    version: Option<String>,
    description: String,
    icon: Option<Vec<u8>>,
    /// 文件名：名称可能重复，用 tooltip 区分同名文件。
    tooltip: String,
    /// 文件名带 `.disabled`：停用的旧备份。
    disabled: bool,
    /// 内容类型，决定没有图标时的占位图标。
    kind: ContentType,
    /// 在线项目图标地址，由共用列表按视口加载。
    icon_url: Option<String>,
}

impl ContentEntry {
    fn from_content(
        content: &LocalContent,
        summary: Option<&ProjectSummary>,
        online_version: Option<&str>,
    ) -> Self {
        let file_name = content
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();

        let fallback_title = content
            .entries
            .iter()
            .map(|entry| entry.name.trim())
            .find(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| strip_content_suffix(&file_name).to_string());
        let title = summary
            .map(|summary| summary.name.trim())
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or(fallback_title);

        // `${file.jarVersion}` 这类占位符要由加载器替换，本地显示出来没有意义。
        let version = content
            .entries
            .iter()
            .filter_map(|entry| entry.version.as_deref())
            .map(str::trim)
            .find(|version| !version.is_empty() && !version.contains("${"))
            .map(str::to_string)
            .or_else(|| online_version.map(str::to_string));

        let fallback_description = content
            .entries
            .iter()
            .filter_map(|entry| entry.description.as_deref())
            .map(str::trim)
            .find(|description| !description.is_empty())
            .map(str::to_string)
            .unwrap_or_default();
        let description = summary
            .map(|summary| summary.description.trim())
            .filter(|description| !description.is_empty())
            .map(str::to_string)
            .unwrap_or(fallback_description);

        let icon = content.entries.iter().find_map(|entry| entry.icon.clone());

        Self {
            title,
            version,
            description,
            icon,
            tooltip: file_name,
            disabled: content.disabled(),
            kind: content.kind,
            icon_url: summary.and_then(|summary| summary.icon_url.clone()),
        }
    }
}

/// `foo.jar.disabled` / `bar.zip.disabled` → `foo` / `bar`。
fn strip_content_suffix(file_name: &str) -> &str {
    let name = file_name.strip_suffix(".disabled").unwrap_or(file_name);
    Path::new(name)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or(name)
}

impl ContentEntry {
    fn into_list_entry(self) -> ContentListEntry {
        let item = ContentListItem {
            title: self.title,
            title_suffix: self.version,
            description: self.description,
            badges: Vec::new(),
            disabled: self.disabled,
            tooltip: Some(self.tooltip),
            icon_name: content_icon_name(self.kind),
            icon_url: self.icon_url,
        };
        ContentListEntry::from_icon_bytes(item, self.icon)
    }
}

/// 在后台线程解码图标；文件少时顺序处理，否则分片并行并保持原顺序。
fn decode_rows(entries: Vec<ContentEntry>) -> Vec<ContentListEntry> {
    const PARALLEL_THRESHOLD: usize = 8;

    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(entries.len());
    if workers <= 1 || entries.len() < PARALLEL_THRESHOLD {
        return entries
            .into_iter()
            .map(ContentEntry::into_list_entry)
            .collect();
    }

    let chunk_size = entries.len().div_ceil(workers);
    let mut entries = entries.into_iter();
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Vec<ContentListEntry>>> = Vec::new();
        loop {
            let chunk: Vec<ContentEntry> = entries.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            handles.push(scope.spawn(move || {
                chunk
                    .into_iter()
                    .map(ContentEntry::into_list_entry)
                    .collect()
            }));
        }
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("内容图标解码线程崩溃"))
            .collect()
    })
}

/// 解码行图标。
async fn decode_entries(entries: Vec<ContentEntry>) -> Result<Vec<ContentListEntry>, String> {
    tokio::task::spawn_blocking(move || decode_rows(entries))
        .await
        .map_err(|err| format!("图标解码任务崩溃：{err}"))
}

fn platform_links(
    identified: &[IdentifiedVersion],
    summaries: &HashMap<ProjectRef, ProjectSummary>,
) -> Vec<PlatformLink> {
    let mut links = Vec::new();
    for version in identified {
        if links
            .iter()
            .any(|link: &PlatformLink| link.provider == version.project.provider)
        {
            continue;
        }
        let Some(summary) = summaries.get(&version.project) else {
            continue;
        };
        let url = summary.page_url.trim();
        if url.is_empty() {
            continue;
        }
        links.push(PlatformLink {
            provider: version.project.provider,
            url: url.to_string(),
        });
    }
    links
}

/// 内容目录的监听策略。
struct ContentWatch {
    dir: PathBuf,
    kind: ContentType,
}

impl WatchSpec for ContentWatch {
    fn targets(&self) -> Vec<WatchTarget> {
        vec![WatchTarget::directory(self.dir.clone())]
    }

    fn accepts(&self, event: &Event) -> bool {
        event_changes_content(event, &self.dir, self.kind)
    }
}

/// 监听内容目录；目录变化时重建 watcher，事件回调通知页面标记待重扫。
pub(super) async fn watch_content(
    initial_dir: PathBuf,
    kind: ContentType,
    mut dirs: tokio::sync::watch::Receiver<PathBuf>,
    shutdown: relm4::ShutdownReceiver,
    mut on_change: impl FnMut() + Send,
) {
    let shutdown = shutdown.wait();
    tokio::pin!(shutdown);
    let mut dir = initial_dir;
    loop {
        let policy = ContentWatch {
            dir: dir.clone(),
            kind,
        };
        let mut watcher = match Watcher::new(RELOAD_DELAY, policy) {
            Ok(watcher) => watcher,
            Err(_) => return,
        };
        loop {
            tokio::select! {
                _ = &mut shutdown => return,
                changed = dirs.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let next = dirs.borrow_and_update().clone();
                    if next != dir {
                        dir = next;
                        break;
                    }
                }
                result = watcher.next_change() => match result {
                    Ok(paths) => {
                        FILE_HASH_CACHE.invalidate_changed(&paths);
                        on_change();
                    }
                    Err(_) => return,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::{Loader, LocalEntry};

    fn entry(loader: Loader, name: &str, description: Option<&str>) -> LocalEntry {
        LocalEntry {
            id: Some(name.to_lowercase()),
            name: name.to_string(),
            version: None,
            loader: Some(loader),
            description: description.map(str::to_string),
            icon: None,
        }
    }

    fn versioned_entry(loader: Loader, name: &str, version: &str) -> LocalEntry {
        LocalEntry {
            version: Some(version.to_string()),
            ..entry(loader, name, None)
        }
    }

    fn content_at(path: &str, entries: Vec<LocalEntry>) -> LocalContent {
        LocalContent {
            path: PathBuf::from(path),
            kind: ContentType::Mod,
            sha1: "00".repeat(20),
            entries,
        }
    }

    fn content(entries: Vec<LocalEntry>) -> LocalContent {
        content_at("/mods/example.jar", entries)
    }

    fn local_entry(content: &LocalContent) -> ContentEntry {
        ContentEntry::from_content(content, None, None)
    }

    #[test]
    fn multi_loader_metadata_merges_into_one_row() {
        let entry = local_entry(&content(vec![
            entry(Loader::Fabric, "Example", None),
            entry(Loader::Quilt, "Example", Some("一个示例模组")),
        ]));

        assert_eq!(entry.title, "Example");
        assert_eq!(entry.description, "一个示例模组");
        assert_eq!(entry.tooltip, "example.jar");
    }

    #[test]
    fn unreadable_jar_falls_back_to_the_file_name() {
        let entry = local_entry(&content_at("/mods/broken.jar.disabled", Vec::new()));

        assert_eq!(entry.title, "broken");
        assert_eq!(entry.description, "");
        assert_eq!(entry.tooltip, "broken.jar.disabled");
        assert!(entry.disabled);
    }

    #[test]
    fn active_content_is_not_marked_as_disabled() {
        let entry = local_entry(&content(vec![entry(Loader::Fabric, "Mod", None)]));

        assert!(!entry.disabled);
        assert!(!entry.into_list_entry().item.disabled);
    }

    #[test]
    fn unidentified_content_has_no_platform_links() {
        let links = platform_links(&[], &HashMap::new());

        assert!(links.is_empty());
    }

    #[test]
    fn online_version_fills_missing_local_version() {
        let source = content(vec![entry(Loader::Fabric, "Mod", None)]);
        let entry = ContentEntry::from_content(&source, None, Some("1.0.0"));

        assert_eq!(entry.version.as_deref(), Some("1.0.0"));
        let row = entry.into_list_entry();
        assert!(row.item.badges.is_empty());
    }

    #[test]
    fn missing_local_and_online_version_keeps_version_absent() {
        let source = content(vec![entry(Loader::Fabric, "Mod", None)]);
        let entry = ContentEntry::from_content(&source, None, None);

        assert_eq!(entry.version, None);
    }

    #[test]
    fn version_is_shown_next_to_the_title() {
        let source = content(vec![versioned_entry(Loader::Fabric, "Mod", "1.2.3")]);

        assert_eq!(source.entries[0].version.as_deref(), Some("1.2.3"));
        let row = local_entry(&source).into_list_entry();
        assert_eq!(row.item.title, "Mod");
        assert_eq!(row.item.title_suffix.as_deref(), Some("1.2.3"));
    }

    #[test]
    fn version_placeholder_is_ignored() {
        let source = content(vec![versioned_entry(
            Loader::Forge,
            "Mod",
            "${file.jarVersion}",
        )]);

        assert_eq!(local_entry(&source).version, None);
    }

    #[test]
    fn missing_description_stays_empty() {
        let entry = local_entry(&content(vec![entry(Loader::Forge, "Quiet", Some("  "))]));

        assert_eq!(entry.description, "");
    }

    #[test]
    fn online_summary_overrides_local_fields() {
        let summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "project"),
            slug: "project".to_string(),
            page_url: "https://modrinth.com/mod/project".to_string(),
            name: "Online Name".to_string(),
            description: "在线描述".to_string(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: Some("https://example.com/icon.png".to_string()),
            kind: ContentType::Mod,
            downloads: 1,
        };
        let source = content(vec![entry(Loader::Fabric, "Local", Some("本地描述"))]);

        let entry = ContentEntry::from_content(&source, Some(&summary), Some("9.9.9"));

        assert_eq!(entry.title, "Online Name");
        assert_eq!(entry.version.as_deref(), Some("9.9.9"));
        assert_eq!(entry.description, "在线描述");
    }

    fn identified(project: &ProjectRef, version: &str) -> IdentifiedVersion {
        IdentifiedVersion {
            project: project.clone(),
            id: format!("{}-{version}", project.id),
            version: Some(version.to_string()),
        }
    }

    fn summary_with_page(project: ProjectRef, page_url: &str) -> ProjectSummary {
        ProjectSummary {
            project,
            slug: "project".to_string(),
            page_url: page_url.to_string(),
            name: "Project".to_string(),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 1,
        }
    }

    #[test]
    fn platform_links_cover_each_identified_platform_once() {
        let modrinth = ProjectRef::new(ProviderId::Modrinth, "mod");
        let curseforge = ProjectRef::new(ProviderId::CurseForge, "42");
        let mut summaries = HashMap::new();
        summaries.insert(
            modrinth.clone(),
            summary_with_page(modrinth.clone(), "https://modrinth.com/mod/project"),
        );
        summaries.insert(
            curseforge.clone(),
            summary_with_page(
                curseforge.clone(),
                "https://www.curseforge.com/minecraft/mc-mods/project",
            ),
        );
        let identified = vec![
            identified(&modrinth, "1.0.0"),
            identified(&curseforge, "2.0.0"),
            identified(&modrinth, "3.0.0"),
        ];

        let links = platform_links(&identified, &summaries);

        assert_eq!(
            links,
            vec![
                PlatformLink {
                    provider: ProviderId::Modrinth,
                    url: "https://modrinth.com/mod/project".to_string(),
                },
                PlatformLink {
                    provider: ProviderId::CurseForge,
                    url: "https://www.curseforge.com/minecraft/mc-mods/project".to_string(),
                },
            ]
        );
    }

    #[test]
    fn platform_links_skip_missing_urls() {
        let modrinth = ProjectRef::new(ProviderId::Modrinth, "mod");
        let curseforge = ProjectRef::new(ProviderId::CurseForge, "42");
        let mut summaries = HashMap::new();
        summaries.insert(modrinth.clone(), summary_with_page(modrinth.clone(), " "));
        summaries.insert(
            curseforge.clone(),
            summary_with_page(
                curseforge.clone(),
                "https://www.curseforge.com/minecraft/mc-mods/project",
            ),
        );
        let identified = vec![
            identified(&modrinth, "1.0.0"),
            identified(&curseforge, "2.0.0"),
        ];

        assert_eq!(
            platform_links(&identified, &summaries),
            vec![PlatformLink {
                provider: ProviderId::CurseForge,
                url: "https://www.curseforge.com/minecraft/mc-mods/project".to_string(),
            }]
        );
    }

    #[test]
    fn stale_scan_results_are_ignored_after_directory_change() {
        let source = dmcl_mirror::Source::new(
            dmcl_mirror::FetchOptions::default(),
            dmcl_mirror::MirrorSet::new(Vec::new()),
            dmcl_mirror::MirrorPolicy::OfficialFirst,
        );
        let providers = crate::pages::download::content::content_providers(&source, None);
        let mut library = ContentLibrary::new(PathBuf::from("/mods/a"), ContentType::Mod);
        assert!(!library.wants_reload(false));
        library.set_visible(true);
        assert!(library.wants_reload(false));

        let first = library.begin_reload(Arc::clone(&providers)).unwrap();
        assert!(!library.wants_reload(false));
        assert!(library.begin_reload(Arc::clone(&providers)).is_none());

        library.set_content_dir(PathBuf::from("/mods/b"));
        assert!(
            library
                .handle_loaded(
                    first.generation,
                    Ok(Rows {
                        items: Vec::new(),
                        infos: Vec::new(),
                    })
                )
                .is_none()
        );
        assert!(library.wants_reload(false));

        library.set_visible(false);
        assert!(!library.wants_reload(false));
    }
}
