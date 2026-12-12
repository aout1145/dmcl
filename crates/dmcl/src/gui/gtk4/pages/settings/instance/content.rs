//! 实例设置页的通用内容管理分类：列出游戏目录里某一类内容。
//!
//! 模组、资源包、光影共用这一个页面，由 [`ContentType`] 决定目录、文件后缀和文案。
//! 先显示本地解析出的兜底信息，再异步用在线渠道的名称 / 描述 / 图标更新；清单命中的
//! 依赖单独显示在最下面。内容目录用 notify 监听，增删文件后自动重扫；分类显示时才扫描，
//! jar 解析、图标解码和在线请求都在后台进行，避免阻塞主线程。

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use dmcl_content::provider::modrinth::Modrinth;
use dmcl_content::{
    local, ContentManager, ContentType, InstalledContent, LocalContent, Manifest, ModLoader,
    ProjectRef, ProjectSummary, ProviderId, Providers,
};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mirror::Source;
use notify::event::{EventKind, ModifyKind};
use notify::{Event, RecursiveMode, Watcher};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::app::{config_store, ConfigRef};

/// 加载器徽章。
pub(crate) const CSS: &str = "\
.dmcl-content-badge { padding: 1px 8px; border-radius: 9999px; \
background-color: color-mix(in srgb, currentColor 12%, transparent); font-size: 0.85em; }";

/// 内容目录的事件通常一串到达，合并成一次重新扫描。
const RELOAD_DELAY: Duration = Duration::from_millis(200);

/// 在线图标缓存：URL → 图标字节；只缓存成功的结果。
type IconCache = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// 还在等在线信息的行：`(是否依赖, 组内下标)`。
type RowKey = (bool, usize);

/// 同时进行的在线图标请求数。
const ONLINE_CONCURRENCY: usize = 3;

pub(crate) struct ContentInit {
    pub root_path: PathBuf,
    pub name: String,
    pub spec: ContentSpec,
}

/// 一类内容的展示与文件规则，由调用方传入。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContentSpec {
    pub kind: ContentType,
    /// 分组标题。
    pub title: &'static str,
    pub empty_title: &'static str,
    pub empty_description: &'static str,
    /// 没有图标时的占位图标。
    pub icon_name: &'static str,
    /// 认作该类内容的扩展名（不含点）。
    pub extensions: &'static [&'static str],
}

/// 「内容管理」分类收到的消息。
#[derive(Debug)]
pub(crate) enum ContentMsg {
    /// 页面变为可见：重新计算游戏目录并扫描。
    Shown,
    /// 页面隐藏；期间不扫描。
    Hidden,
    /// 用系统文件管理器打开内容目录。
    OpenFolder,
    /// 重新计算游戏目录并扫描。
    Reload,
    /// 后台扫描完成；`generation` 用于丢弃旧请求的结果。
    Loaded {
        generation: u64,
        result: Result<Rows, String>,
    },
    /// 滚动位置变了：重新计算可视行。
    ViewportChanged,
    /// 某一行在线信息取回；只更新这一行。
    RowUpdate {
        generation: u64,
        deps: bool,
        index: usize,
        row: ContentRowInit,
    },
    /// 实例改名了，游戏目录可能跟着变。
    Renamed(String),
}

/// 一行待取的在线信息。
struct OnlineItem {
    content: LocalContent,
    managed: bool,
    summary: Option<ProjectSummary>,
    /// 在线识别到的版本号；本地元数据没有版本时用它兜底。
    version: Option<String>,
    icon_url: Option<String>,
}

/// 两个分组的结果：用户内容与依赖。
#[derive(Debug)]
pub(crate) struct Rows {
    user: Vec<ContentRowInit>,
    deps: Vec<ContentRowInit>,
}

pub(crate) struct ContentPage {
    config: ConfigRef,
    root_path: PathBuf,
    name: String,
    spec: ContentSpec,
    /// 当前生效的游戏目录：版本隔离开启时是实例目录，否则是 root。
    game_dir: PathBuf,
    manager: Arc<ContentManager>,
    source: Source,
    /// 已下载的在线图标，按 URL 缓存。
    icons: IconCache,
    /// 当前可视行，在线信息优先取这些行；由页面按滚动位置刷新。
    priority: Arc<Mutex<VecDeque<RowKey>>>,
    items: FactoryVecDeque<ContentRow>,
    deps: FactoryVecDeque<ContentRow>,
    /// 页面当前是否显示；隐藏时忽略后台触发的重扫。
    visible: bool,
    /// 首次扫描还没完成；列表为空时用它显示载入状态。
    loading: bool,
    error: Option<String>,
    generation: u64,
    watch_task: Option<TaskGuard>,
}

/// 组件里的后台任务；drop 时主动中止。
struct TaskGuard(relm4::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ContentPage {
    type Init = ContentInit;
    type Input = ContentMsg;
    type Output = ();

    view! {
        gtk::Stack {
            set_vexpand: true,

            add_named[Some("list")] = &adw::PreferencesPage {
                #[local_ref]
                items_group -> adw::PreferencesGroup {},

                #[local_ref]
                deps_group -> adw::PreferencesGroup {},
            },

            add_named[Some("loading")] = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    add_css_class: "dim-label",
                    set_label: "正在读取模组…",
                },
            },

            add_named[Some("empty")] = &adw::StatusPage {
                #[watch]
                set_icon_name: Some(model.empty_icon()),
                #[watch]
                set_title: model.empty_title(),
                #[watch]
                set_description: Some(model.empty_description()),
            },

            #[watch]
            set_visible_child_name: if model.loading
                && model.items.is_empty()
                && model.deps.is_empty()
            {
                "loading"
            } else if model.items.is_empty() && model.deps.is_empty() {
                "empty"
            } else {
                "list"
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        let game_dir = effective_game_dir(&config, &init.root_path, &init.name);

        let source = config.read().download_source();
        let manager = Arc::new(ContentManager::new(Providers::new(vec![(
            ProviderId::Modrinth,
            Arc::new(Modrinth::new(source.clone())),
        )])));

        let open_folder = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("打开文件夹")
            .valign(gtk::Align::Center)
            .build();
        open_folder.add_css_class("flat");
        open_folder.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(ContentMsg::OpenFolder)
        });

        let spec = init.spec;
        let group = adw::PreferencesGroup::builder()
            .title(spec.title)
            .header_suffix(&open_folder)
            .build();
        let items = FactoryVecDeque::builder().launch(group).detach();
        let deps = FactoryVecDeque::builder()
            .launch(
                adw::PreferencesGroup::builder()
                    .title("依赖")
                    .description("由 dmcl 作为依赖安装的文件")
                    .build(),
            )
            .detach();

        let mut model = Self {
            config,
            root_path: init.root_path,
            name: init.name,
            spec,
            game_dir,
            manager,
            source,
            icons: Arc::new(Mutex::new(HashMap::new())),
            priority: Arc::new(Mutex::new(VecDeque::new())),
            items,
            deps,
            visible: false,
            loading: true,
            error: None,
            generation: 0,
            watch_task: None,
        };
        let items_group = model.items.widget();
        let deps_group = model.deps.widget();
        deps_group.set_visible(false);
        let widgets = view_output!();

        // 滚动时重算可视行，在线请求优先处理看得见的行。
        if let Some(scrolled) = items_group
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        {
            let adjustment = scrolled.vadjustment();
            let value_sender = sender.clone();
            adjustment.connect_value_changed(move |_| {
                value_sender.input(ContentMsg::ViewportChanged);
            });
            let changed_sender = sender.clone();
            adjustment.connect_changed(move |_| {
                changed_sender.input(ContentMsg::ViewportChanged);
            });
        }

        // 分类被切走时不扫描；切回来时重新计算目录并扫描。
        root_widget.connect_map({
            let sender = sender.clone();
            move |_| sender.input(ContentMsg::Shown)
        });
        root_widget.connect_unmap({
            let sender = sender.clone();
            move |_| sender.input(ContentMsg::Hidden)
        });

        model.restart_watch(sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentMsg::Shown => {
                self.visible = true;
                self.reload(&sender);
            }
            ContentMsg::Hidden => self.visible = false,
            ContentMsg::OpenFolder => self.open_folder(),
            ContentMsg::Reload => {
                if self.visible {
                    self.reload(&sender);
                }
            }
            ContentMsg::Loaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.loading = false;
                match result {
                    Ok(rows) => {
                        self.error = None;
                        self.apply_rows(rows);
                        let sender = sender.clone();
                        glib::idle_add_local_once(move || {
                            sender.input(ContentMsg::ViewportChanged);
                        });
                    }
                    // StatusPage 的描述按 Pango 标记解析，错误里的路径可能含 `&`。
                    Err(err) => self.error = Some(glib::markup_escape_text(&err).to_string()),
                }
            }
            ContentMsg::ViewportChanged => self.refresh_priority(),
            ContentMsg::RowUpdate {
                generation,
                deps,
                index,
                row,
            } => {
                if generation != self.generation {
                    return;
                }
                let factory = if deps { &self.deps } else { &self.items };
                if index < factory.len() {
                    factory.send(index, ContentRowMsg::Update(row));
                }
            }
            ContentMsg::Renamed(name) => {
                self.name = name;
                if self.visible {
                    self.reload(&sender);
                }
            }
        }
    }
}

impl ContentPage {
    /// 重算游戏目录并扫描；目录变了就换监听目标。
    fn reload(&mut self, sender: &ComponentSender<Self>) {
        let game_dir = effective_game_dir(&self.config, &self.root_path, &self.name);
        if game_dir != self.game_dir {
            self.game_dir = game_dir;
            self.restart_watch(sender.clone());
        }

        self.generation += 1;
        self.loading = true;
        self.error = None;
        let generation = self.generation;
        let game_dir = self.game_dir.clone();
        let spec = self.spec;
        let manager = Arc::clone(&self.manager);
        let source = self.source.clone();
        let icons = Arc::clone(&self.icons);
        let priority = Arc::clone(&self.priority);
        let manifest_file = manifest_path(&self.root_path, &self.name);
        let sender = sender.clone();

        relm4::spawn(async move {
            let contents = match local::scan(&game_dir, spec.kind).await {
                Ok(contents) => contents,
                Err(err) => {
                    let _ = sender.input_sender().send(ContentMsg::Loaded {
                        generation,
                        result: Err(format!("{err:#}")),
                    });
                    return;
                }
            };

            // 先用本地兜底立即显示。
            let manifest = load_manifest(&manifest_file);
            let result = decode_entries(local_entries(&contents, &manifest, spec)).await;
            if sender
                .input_sender()
                .send(ContentMsg::Loaded { generation, result })
                .is_err()
            {
                return;
            }

            // 在线信息按可视范围优先、分块并发地取；每取到一行就更新一行。
            let installed = manager.identify(contents, &manifest).await;
            let summaries = load_summaries(&manager, &installed).await;

            let mut items: HashMap<RowKey, OnlineItem> = HashMap::new();
            let mut pending: Vec<RowKey> = Vec::new();
            let mut user_index = 0;
            let mut deps_index = 0;
            for item in installed {
                let index = if item.managed {
                    let index = deps_index;
                    deps_index += 1;
                    index
                } else {
                    let index = user_index;
                    user_index += 1;
                    index
                };
                let key = (item.managed, index);
                let summary = item
                    .identified
                    .as_ref()
                    .and_then(|version| summaries.get(&version.project))
                    .cloned();
                let icon_url = summary
                    .as_ref()
                    .and_then(|summary| summary.icon_url.clone());
                if summary.is_some() {
                    pending.push(key);
                }
                let version = item
                    .identified
                    .as_ref()
                    .map(|version| version.version.clone());
                items.insert(
                    key,
                    OnlineItem {
                        content: item.content,
                        managed: item.managed,
                        summary,
                        version,
                        icon_url,
                    },
                );
            }

            let mut tasks = tokio::task::JoinSet::new();
            loop {
                while tasks.len() < ONLINE_CONCURRENCY {
                    let Some(key) = take_next(&priority, &mut pending) else {
                        break;
                    };
                    let Some(item) = items.remove(&key) else {
                        continue;
                    };
                    let source = source.clone();
                    let icons = Arc::clone(&icons);
                    tasks.spawn(async move {
                        let online_icon = match &item.icon_url {
                            Some(url) => fetch_icon(&source, &icons, url).await,
                            None => None,
                        };
                        let entry = ContentEntry::from_content(
                            &item.content,
                            item.managed,
                            item.summary.as_ref(),
                            item.version.as_deref(),
                            online_icon.as_deref(),
                            spec.icon_name,
                        );
                        (key, decode_entry(entry).await)
                    });
                }

                let Some(joined) = tasks.join_next().await else {
                    break;
                };
                let Ok((key, Some(row))) = joined else {
                    continue;
                };
                if sender
                    .input_sender()
                    .send(ContentMsg::RowUpdate {
                        generation,
                        deps: key.0,
                        index: key.1,
                        row,
                    })
                    .is_err()
                {
                    return;
                }
            }
        });
    }

    fn apply_rows(&mut self, rows: Rows) {
        let unchanged = |factory: &FactoryVecDeque<ContentRow>, inits: &[ContentRowInit]| {
            factory.len() == inits.len()
                && factory
                    .iter()
                    .zip(inits)
                    .all(|(row, init)| row.same_as(init))
        };
        if unchanged(&self.items, &rows.user) && unchanged(&self.deps, &rows.deps) {
            return;
        }

        let Rows {
            user,
            deps: dependencies,
        } = rows;
        {
            let mut guard = self.items.guard();
            guard.clear();
            for row in user {
                guard.push_back(row);
            }
        }
        {
            let mut guard = self.deps.guard();
            guard.clear();
            for row in dependencies {
                guard.push_back(row);
            }
        }
        self.deps.widget().set_visible(!self.deps.is_empty());
        self.refresh_priority();
    }

    /// 重新计算可视行，供在线请求优先处理。
    fn refresh_priority(&self) {
        let Some(scrolled) = self
            .items
            .widget()
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
        else {
            return;
        };
        let page_size = scrolled.vadjustment().page_size() as f32;
        let mut visible = VecDeque::new();
        for (deps, group) in [(false, self.items.widget()), (true, self.deps.widget())] {
            if !group.is_visible() {
                continue;
            }
            let Some(list) = find_list_box(group.upcast_ref::<gtk::Widget>()) else {
                continue;
            };
            let mut index = 0;
            let mut child = list.first_child();
            while let Some(row) = child {
                if let Some(bounds) = row.compute_bounds(&scrolled) {
                    if bounds.y() < page_size && bounds.y() + bounds.height() > 0.0 {
                        visible.push_back((deps, index));
                    }
                }
                index += 1;
                child = row.next_sibling();
            }
        }
        if let Ok(mut priority) = self.priority.lock() {
            *priority = visible;
        }
    }

    fn restart_watch(&mut self, sender: ComponentSender<Self>) {
        self.watch_task = Some(TaskGuard(relm4::spawn(watch_content(
            self.game_dir.join(self.spec.kind.dir()),
            self.spec,
            sender,
        ))));
    }

    /// 用系统文件管理器打开内容目录；目录不存在时退到游戏目录。
    fn open_folder(&self) {
        let game_dir = effective_game_dir(&self.config, &self.root_path, &self.name);
        let content_dir = game_dir.join(self.spec.kind.dir());
        let target = if content_dir.is_dir() {
            content_dir
        } else {
            game_dir
        };
        let launcher = gtk::FileLauncher::new(Some(&gtk::gio::File::for_path(target)));
        launcher.launch(
            relm4::main_adw_application().active_window().as_ref(),
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    }

    fn empty_icon(&self) -> &'static str {
        if self.error.is_some() {
            "dialog-warning-symbolic"
        } else {
            self.spec.icon_name
        }
    }

    fn empty_title(&self) -> &'static str {
        if self.error.is_some() {
            "无法读取内容目录"
        } else {
            self.spec.empty_title
        }
    }

    fn empty_description(&self) -> &str {
        match &self.error {
            Some(err) => err,
            None => self.spec.empty_description,
        }
    }
}

/// 实例生效的游戏目录，和启动流程使用同一套版本隔离规则。
fn effective_game_dir(config: &ConfigRef, root: &Path, name: &str) -> PathBuf {
    let isolated = config
        .read()
        .load_instance_sync(root, name)
        .launch
        .version_isolation;
    if isolated {
        version_dir(root, name)
    } else {
        root.to_path_buf()
    }
}

/// `versions/<name>/.dmcl/content.json`。
fn manifest_path(root_path: &Path, version_name: &str) -> PathBuf {
    version_dir(root_path, version_name)
        .join(".dmcl")
        .join("content.json")
}

/// 读取依赖清单；文件不存在或解析失败时按空清单处理。
fn load_manifest(path: &Path) -> Manifest {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_else(|err| {
            eprintln!("解析 {} 失败：{err}", path.display());
            Manifest::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Manifest::default(),
        Err(err) => {
            eprintln!("无法读取 {}：{err}", path.display());
            Manifest::default()
        }
    }
}

/// 一个内容文件整理后的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentEntry {
    title: String,
    /// 本地元数据声明的版本；没有时用在线识别结果。
    version: Option<String>,
    description: String,
    icon: Option<Vec<u8>>,
    kinds: Vec<ModLoader>,
    /// 文件名：名称可能重复，用 tooltip 区分同名文件。
    tooltip: String,
    /// 清单命中：由 dmcl 作为依赖安装。
    managed: bool,
    /// 没有图标时的占位图标。
    icon_name: &'static str,
}

impl ContentEntry {
    fn from_content(
        content: &LocalContent,
        managed: bool,
        summary: Option<&ProjectSummary>,
        online_version: Option<&str>,
        online_icon: Option<&[u8]>,
        icon_name: &'static str,
    ) -> Self {
        let file_name = content
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut kinds: Vec<ModLoader> = content
            .entries
            .iter()
            .filter_map(|entry| entry.loader)
            .collect();
        kinds.sort();
        kinds.dedup();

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

        let local_icon = content.entries.iter().find_map(|entry| entry.icon.clone());
        let icon = online_icon.map(<[u8]>::to_vec).or(local_icon);

        Self {
            title,
            version,
            description,
            icon,
            kinds,
            tooltip: file_name,
            managed,
            icon_name,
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

/// 名称后接小号、变淡的版本号；拼成 Pango 标记前先转义纯文本。
fn title_markup(title: &str, version: Option<&str>) -> String {
    let title = glib::markup_escape_text(title);
    match version {
        Some(version) => format!(
            "{title} <span size=\"small\" alpha=\"60%\">{}</span>",
            glib::markup_escape_text(version)
        ),
        None => title.into(),
    }
}

/// 描述固定占一行：合并换行和连续空白，没有描述时用不换行空格占位，
/// 让所有行高度一致；超长部分由 `subtitle_lines(1)` 截断并加省略号。
fn single_line(description: &str) -> String {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "\u{a0}".to_string()
    } else {
        text
    }
}

/// 工厂的初始化参数：展示字段和后台解码好的图标。
#[derive(Debug)]
pub(crate) struct ContentRowInit {
    title: String,
    description: String,
    icon: Option<gdk::Texture>,
    /// 图标字节的摘要：纹理每次重扫都会新建，用它判断内容有没有变化。
    icon_digest: u64,
    kinds: Vec<ModLoader>,
    tooltip: String,
    icon_name: &'static str,
}

impl ContentRowInit {
    fn from_entry(entry: ContentEntry) -> Self {
        let ContentEntry {
            title,
            version,
            description,
            icon,
            kinds,
            tooltip,
            managed: _,
            icon_name,
        } = entry;
        let icon_digest = icon.as_deref().map(hash_icon).unwrap_or(0);
        let icon =
            icon.and_then(|bytes| gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok());

        Self {
            title: title_markup(&title, version.as_deref()),
            description: glib::markup_escape_text(&single_line(&description)).into(),
            icon,
            icon_digest,
            kinds,
            tooltip,
            icon_name,
        }
    }
}

fn hash_icon(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// 在后台线程解码图标；文件少时顺序处理，否则分片并行并保持原顺序。
fn decode_rows(entries: Vec<ContentEntry>) -> Vec<ContentRowInit> {
    const PARALLEL_THRESHOLD: usize = 8;

    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(entries.len());
    if workers <= 1 || entries.len() < PARALLEL_THRESHOLD {
        return entries
            .into_iter()
            .map(ContentRowInit::from_entry)
            .collect();
    }

    let chunk_size = entries.len().div_ceil(workers);
    let mut entries = entries.into_iter();
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Vec<ContentRowInit>>> = Vec::new();
        loop {
            let chunk: Vec<ContentEntry> = entries.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            handles.push(
                scope.spawn(move || chunk.into_iter().map(ContentRowInit::from_entry).collect()),
            );
        }
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("内容图标解码线程崩溃"))
            .collect()
    })
}

/// 按依赖归属拆成两组并解码图标。
async fn decode_entries(entries: Vec<ContentEntry>) -> Result<Rows, String> {
    relm4::spawn_blocking(move || {
        let (user, deps) = entries.into_iter().partition(|entry| !entry.managed);
        Rows {
            user: decode_rows(user),
            deps: decode_rows(deps),
        }
    })
    .await
    .map_err(|err| format!("图标解码任务崩溃：{err}"))
}

/// 本地兜底：只用扫描结果和清单归属。
fn local_entries(
    contents: &[LocalContent],
    manifest: &Manifest,
    spec: ContentSpec,
) -> Vec<ContentEntry> {
    contents
        .iter()
        .map(|content| {
            ContentEntry::from_content(
                content,
                manifest.is_managed(&content.sha1),
                None,
                None,
                None,
                spec.icon_name,
            )
        })
        .collect()
}

/// 按提供方批量取项目摘要；单个源失败时保留本地兜底。
async fn load_summaries(
    manager: &ContentManager,
    installed: &[InstalledContent],
) -> HashMap<ProjectRef, ProjectSummary> {
    let mut by_provider: BTreeMap<ProviderId, Vec<String>> = BTreeMap::new();
    for item in installed {
        let Some(version) = &item.identified else {
            continue;
        };
        by_provider
            .entry(version.project.provider)
            .or_default()
            .push(version.project.id.clone());
    }

    let mut summaries = HashMap::new();
    for (provider_id, mut ids) in by_provider {
        ids.sort();
        ids.dedup();
        let Some(provider) = manager.providers().get(provider_id) else {
            continue;
        };
        let Ok(projects) = provider.projects(&ids).await else {
            continue;
        };
        for project in projects {
            summaries.insert(project.project.clone(), project);
        }
    }
    summaries
}

/// 取一个在线图标，按 URL 缓存成功结果；失败返回 None。
async fn fetch_icon(source: &Source, cache: &IconCache, url: &str) -> Option<Vec<u8>> {
    if let Some(cached) = cache.lock().expect("图标缓存锁中毒").get(url).cloned() {
        return Some(cached);
    }
    let bytes = async {
        let response = source.client().get(url).send().await.ok()?;
        let response = response.error_for_status().ok()?;
        let bytes = response.bytes().await.ok()?;
        Some(bytes.to_vec())
    }
    .await;
    if let Some(bytes) = &bytes {
        cache
            .lock()
            .expect("图标缓存锁中毒")
            .insert(url.to_string(), bytes.clone());
    }
    bytes
}

/// 解码单行图标；失败时丢弃这一行的在线更新。
async fn decode_entry(entry: ContentEntry) -> Option<ContentRowInit> {
    relm4::spawn_blocking(move || ContentRowInit::from_entry(entry))
        .await
        .ok()
}

/// 列表里的一行：图标、名称、描述与加载器徽章。
pub(crate) struct ContentRow {
    title: String,
    description: String,
    icon: Option<gdk::Texture>,
    icon_digest: u64,
    kinds: Vec<ModLoader>,
    tooltip: String,
    icon_name: &'static str,
}

impl ContentRow {
    /// 和一次新扫描的结果是否完全一致；纹理不比，改用图标摘要。
    fn same_as(&self, init: &ContentRowInit) -> bool {
        self.title == init.title
            && self.description == init.description
            && self.kinds == init.kinds
            && self.tooltip == init.tooltip
            && self.icon_name == init.icon_name
            && self.icon_digest == init.icon_digest
    }
}

/// 单行的在线更新。
#[derive(Debug)]
pub(crate) enum ContentRowMsg {
    Update(ContentRowInit),
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for ContentRow {
    type Init = ContentRowInit;
    type Input = ContentRowMsg;
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_activatable: false,
            set_focusable: false,
            // 标题和描述在构造时已经转义，这里的标记只有额外的版本号 span。
            set_use_markup: true,
            #[watch]
            set_title: &self.title,
            #[watch]
            set_subtitle: &self.description,
            set_subtitle_lines: 1,
            #[watch]
            set_tooltip_text: Some(&self.tooltip),

            add_prefix = &gtk::Box {
                set_size_request: (40, 40),
                set_valign: gtk::Align::Center,

                adw::Clamp {
                    set_maximum_size: 40,
                    set_tightening_threshold: 40,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: self.icon.is_some(),

                    gtk::Picture {
                        set_content_fit: gtk::ContentFit::Contain,
                        set_can_shrink: true,
                        #[watch]
                        set_paintable: self.icon.as_ref(),
                    },
                },

                gtk::Image {
                    set_icon_name: Some(self.icon_name),
                    set_pixel_size: 28,
                    // 与真实图标占同样的 40px 槽位，图标在槽位里居中。
                    set_size_request: (40, -1),
                    add_css_class: "dim-label",
                    #[watch]
                    set_visible: self.icon.is_none(),
                },
            },

            add_suffix = &gtk::Label {
                set_label: "Fabric",
                add_css_class: "dmcl-content-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModLoader::Fabric),
            },

            add_suffix = &gtk::Label {
                set_label: "Quilt",
                add_css_class: "dmcl-content-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModLoader::Quilt),
            },

            add_suffix = &gtk::Label {
                set_label: "Forge",
                add_css_class: "dmcl-content-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModLoader::Forge),
            },

            add_suffix = &gtk::Label {
                set_label: "NeoForge",
                add_css_class: "dmcl-content-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModLoader::NeoForge),
            },
        }
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            ContentRowMsg::Update(init) => {
                let ContentRowInit {
                    title,
                    description,
                    icon,
                    icon_digest,
                    kinds,
                    tooltip,
                    icon_name,
                } = init;
                self.title = title;
                self.description = description;
                self.icon = icon;
                self.icon_digest = icon_digest;
                self.kinds = kinds;
                self.tooltip = tooltip;
                self.icon_name = icon_name;
            }
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let ContentRowInit {
            title,
            description,
            icon,
            icon_digest,
            kinds,
            tooltip,
            icon_name,
        } = init;
        Self {
            title,
            description,
            icon,
            icon_digest,
            kinds,
            tooltip,
            icon_name,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        _sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        widgets
    }
}

/// 监听内容目录；目录还不存在时监听最近的存在祖先，等它出现后再换过去。
async fn watch_content(
    content_dir: PathBuf,
    spec: ContentSpec,
    sender: ComponentSender<ContentPage>,
) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let mut watcher = match notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event {
            let _ = tx.send(event);
        }
    }) {
        Ok(watcher) => watcher,
        Err(_) => return,
    };
    let mut watched: Option<PathBuf> = None;

    loop {
        let target = watch_target(&content_dir);
        if target != watched {
            if let Some(old) = watched.take() {
                let _ = watcher.unwatch(&old);
            }
            match target {
                Some(path) => match watcher.watch(&path, RecursiveMode::NonRecursive) {
                    Ok(()) => watched = Some(path),
                    Err(_) => return,
                },
                None => return,
            }
        }

        let Some(event) = rx.recv().await else {
            break;
        };
        if !event_changes_content(&event, &content_dir, spec) {
            continue;
        }

        // 连续写入时不断推迟截止时间，等事件静默后再扫一次，避免边写边扫。
        let mut deadline = tokio::time::Instant::now() + RELOAD_DELAY;
        loop {
            tokio::select! {
                event = rx.recv() => {
                    let Some(event) = event else {
                        return;
                    };
                    if event_changes_content(&event, &content_dir, spec) {
                        deadline = tokio::time::Instant::now() + RELOAD_DELAY;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        if sender.input_sender().send(ContentMsg::Reload).is_err() {
            break;
        }
    }
}

/// 优先监听内容目录本身；不存在时监听最近的存在祖先。
fn watch_target(content_dir: &Path) -> Option<PathBuf> {
    if content_dir.exists() {
        return Some(content_dir.to_path_buf());
    }
    let mut current = content_dir;
    while !current.exists() {
        current = current.parent()?;
    }
    Some(current.to_path_buf())
}

/// 只关心内容目录本身及其直接子项里的内容文件：增删、重命名或整体重写。
/// 下载过程中的 `.part` 等临时文件不会触发重扫。
fn event_changes_content(event: &Event, content_dir: &Path, spec: ContentSpec) -> bool {
    let touches_content = event.paths.iter().any(|path| {
        path == content_dir
            || (path.parent() == Some(content_dir)
                && path
                    .file_name()
                    .is_some_and(|name| is_content_file_name(&name.to_string_lossy(), spec)))
    });
    if !touches_content {
        return false;
    }
    matches!(
        event.kind,
        EventKind::Any
            | EventKind::Other
            | EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(
                ModifyKind::Any | ModifyKind::Name(_) | ModifyKind::Data(_) | ModifyKind::Other
            )
    )
}

/// 扩展名和停用后缀与 `dmcl-content` 的扫描规则一致。
fn is_content_file_name(name: &str, spec: ContentSpec) -> bool {
    let name = name.strip_suffix(".disabled").unwrap_or(name);
    Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            spec.extensions
                .iter()
                .any(|wanted| extension.eq_ignore_ascii_case(wanted))
        })
}

/// 从优先队列里取下一行：可视行优先，没有就按原顺序。
fn take_next(priority: &Arc<Mutex<VecDeque<RowKey>>>, pending: &mut Vec<RowKey>) -> Option<RowKey> {
    if let Ok(mut priority) = priority.lock() {
        while let Some(key) = priority.pop_front() {
            if let Some(position) = pending.iter().position(|candidate| *candidate == key) {
                return Some(pending.remove(position));
            }
        }
    }
    (!pending.is_empty()).then(|| pending.remove(0))
}

/// 找到 `AdwPreferencesGroup` 内部的 `GtkListBox`，用来判断哪些行可见。
fn find_list_box(widget: &gtk::Widget) -> Option<gtk::ListBox> {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        return Some(list.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_list_box(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::LocalEntry;

    fn entry(loader: ModLoader, name: &str, description: Option<&str>) -> LocalEntry {
        LocalEntry {
            id: Some(name.to_lowercase()),
            name: name.to_string(),
            version: None,
            loader: Some(loader),
            description: description.map(str::to_string),
            icon: None,
        }
    }

    fn versioned_entry(loader: ModLoader, name: &str, version: &str) -> LocalEntry {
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

    fn spec() -> ContentSpec {
        ContentSpec {
            kind: ContentType::Mod,
            title: "已安装的模组",
            empty_title: "没有安装模组",
            empty_description: "把模组文件放进 mods 目录后会自动显示在这里。",
            icon_name: "application-x-addon-symbolic",
            extensions: &["jar"],
        }
    }

    fn local_entry(content: &LocalContent) -> ContentEntry {
        ContentEntry::from_content(content, false, None, None, None, spec().icon_name)
    }

    #[test]
    fn multi_loader_metadata_merges_into_one_row() {
        let entry = local_entry(&content(vec![
            entry(ModLoader::Fabric, "Example", None),
            entry(ModLoader::Quilt, "Example", Some("一个示例模组")),
        ]));

        assert_eq!(entry.title, "Example");
        assert_eq!(entry.description, "一个示例模组");
        assert_eq!(entry.kinds, vec![ModLoader::Fabric, ModLoader::Quilt]);
        assert_eq!(entry.tooltip, "example.jar");
    }

    #[test]
    fn unreadable_jar_falls_back_to_the_file_name() {
        let entry = local_entry(&content_at("/mods/broken.jar.disabled", Vec::new()));

        assert_eq!(entry.title, "broken");
        assert_eq!(entry.description, "");
        assert!(entry.kinds.is_empty());
        assert_eq!(entry.tooltip, "broken.jar.disabled");
    }

    #[test]
    fn version_is_shown_next_to_the_title() {
        let source = content(vec![versioned_entry(ModLoader::Fabric, "Mod", "1.2.3")]);

        assert_eq!(source.entries[0].version.as_deref(), Some("1.2.3"));
        let row = ContentRowInit::from_entry(local_entry(&source));
        assert_eq!(
            row.title,
            "Mod <span size=\"small\" alpha=\"60%\">1.2.3</span>"
        );
    }

    #[test]
    fn version_placeholder_is_ignored() {
        let source = content(vec![versioned_entry(
            ModLoader::Forge,
            "Mod",
            "${file.jarVersion}",
        )]);

        assert_eq!(local_entry(&source).version, None);
    }

    #[test]
    fn title_markup_escapes_plain_text() {
        assert_eq!(
            title_markup("A&B", Some("1<2")),
            "A&amp;B <span size=\"small\" alpha=\"60%\">1&lt;2</span>"
        );
    }

    #[test]
    fn missing_description_stays_empty() {
        let entry = local_entry(&content(vec![entry(ModLoader::Forge, "Quiet", Some("  "))]));

        assert_eq!(entry.description, "");
    }

    #[test]
    fn online_summary_overrides_local_fields() {
        let summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "project"),
            page_url: "https://modrinth.com/mod/project".to_string(),
            name: "Online Name".to_string(),
            description: "在线描述".to_string(),
            icon_url: Some("https://example.com/icon.png".to_string()),
            kind: ContentType::Mod,
            downloads: 1,
        };
        let source = content(vec![entry(ModLoader::Fabric, "Local", Some("本地描述"))]);

        let entry = ContentEntry::from_content(
            &source,
            true,
            Some(&summary),
            Some("9.9.9"),
            Some(b"icon"),
            spec().icon_name,
        );

        assert_eq!(entry.title, "Online Name");
        assert_eq!(entry.version.as_deref(), Some("9.9.9"));
        assert_eq!(entry.description, "在线描述");
        assert_eq!(entry.icon.as_deref(), Some(&b"icon"[..]));
        assert!(entry.managed);
    }

    #[test]
    fn manifest_marks_dependencies_for_the_second_group() {
        let source = content(vec![entry(ModLoader::Fabric, "Library", None)]);
        let mut manifest = Manifest::default();
        manifest.dependencies.insert(source.sha1.clone());

        let entries = local_entries(std::slice::from_ref(&source), &manifest, spec());

        assert!(entries[0].managed);
        assert!(!local_entries(&[source], &Manifest::default(), spec())[0].managed);
    }

    #[test]
    fn description_is_collapsed_to_one_line() {
        assert_eq!(
            single_line("第一行\n第二行  第三行"),
            "第一行 第二行 第三行"
        );
        assert_eq!(single_line("普通描述"), "普通描述");
        // 空描述用不换行空格占位，保持行高一致。
        assert_eq!(single_line(" \n\t"), "\u{a0}");
    }

    #[test]
    fn watcher_only_cares_about_content_entries() {
        use notify::event::CreateKind;
        use notify::EventKind;

        let mods = Path::new("/game/mods");
        let created = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/example.jar"));
        let nested = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/extra/example.jar"));
        let accessed = Event::new(EventKind::Access(notify::event::AccessKind::Read))
            .add_path(PathBuf::from("/game/mods/example.jar"));
        let unrelated = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/logs/latest.log"));
        let partial = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/example.jar.part"));
        let content_dir =
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(PathBuf::from("/game/mods"));

        assert!(event_changes_content(&created, mods, spec()));
        assert!(event_changes_content(&content_dir, mods, spec()));
        assert!(!event_changes_content(&nested, mods, spec()));
        assert!(!event_changes_content(&accessed, mods, spec()));
        assert!(!event_changes_content(&unrelated, mods, spec()));
        assert!(!event_changes_content(&partial, mods, spec()));

        let packs = Path::new("/game/resourcepacks");
        let pack = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/resourcepacks/pack.zip"));
        let jar = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/resourcepacks/pack.jar"));
        let pack_spec = ContentSpec {
            kind: ContentType::ResourcePack,
            title: "已安装的资源包",
            empty_title: "没有安装资源包",
            empty_description: "",
            icon_name: "image-x-generic-symbolic",
            extensions: &["zip"],
        };
        assert!(event_changes_content(&pack, packs, pack_spec));
        assert!(!event_changes_content(&jar, packs, pack_spec));
    }
}
