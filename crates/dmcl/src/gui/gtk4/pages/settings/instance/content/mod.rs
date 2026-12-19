//! 实例设置页的通用内容管理分类：列出游戏目录里某一类内容。
//!
//! 模组、资源包、光影共用这一个页面，由 [`ContentType`] 决定目录、文件后缀和文案。
//! 载入时扫描本地文件、按哈希识别版本并批量取项目摘要，列表出现时名称、描述和版本已经
//! 就绪；图标在行进入视口附近后分块下载。内容目录由 [`crate::gui::gtk4::watch`]
//! 监听，增删文件后自动重扫；分类显示时才扫描，jar 解析、图标解码和在线请求都在后台进行，
//! 避免阻塞主线程。每行右侧提供禁用 / 启用开关，点击行打开详情对话框，展示图标、名称、版本、
//! 各平台项目页链接与升级入口（无法在线识别的内容不显示升级）；顶部可一次检查并升级全部
//! 可升级内容。关闭版本隔离时只管理共享的根目录，页面顶部提示未开启，开启后可使用完整功能。

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dmcl_content::provider::curseforge::effective_api_key;
use dmcl_content::{
    ContentType, IdentifiedVersion, InstalledContent, InstalledIndex, LocalContent, ProjectRef,
    ProjectSummary, ProviderId, Providers, UpgradeCandidate, UpgradeCheck, UpgradePlan, local,
};
use dmcl_game::VersionRef;
use dmcl_mcmeta::layout::version_dir;
use dmcl_mirror::Source;
use notify::Event;
use notify::event::{EventKind, ModifyKind};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::config::Config;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::download::content::{
    content_icon_name, content_install_label, content_kind_label, content_providers, download_task,
};
use crate::gui::gtk4::watch::{DirWatcher, WatchPolicy, nearest_existing};
use crate::gui::gtk4::widgets::content_list::{
    ContentAction, ContentList, ContentListEntry, ContentListInit, ContentListItem, ContentListMsg,
    ContentListOut,
};
use crate::gui::gtk4::widgets::online_icon::icon_cache;

mod detail;
use detail::{ContentDetailDialog, ContentDetailInit, ContentDetailMsg, ContentDetailOut};
mod upgrade;
use upgrade::{AvailableUpdate, UpgradeDialog, UpgradeDialogInit, UpgradeDialogOut};

/// 内容目录的事件通常一串到达，合并成一次重新扫描。
const RELOAD_DELAY: Duration = Duration::from_millis(200);

pub(crate) struct ContentInit {
    pub root_path: PathBuf,
    pub name: String,
    pub spec: ContentSpec,
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
}

/// 一类内容的展示与文件规则，由调用方传入。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContentSpec {
    pub kind: ContentType,
    /// 分组标题。
    pub title: &'static str,
    /// 分组标题下的说明文字。
    pub description: &'static str,
    pub empty_title: &'static str,
    /// 认作该类内容的扩展名（不含点）。
    pub extensions: &'static [&'static str],
    /// 目录本身也可以是一类内容（资源包 / 光影可以是未打包目录）。
    pub directories: bool,
}

/// 内容管理页发给实例设置页的动作。
#[derive(Debug)]
pub(crate) enum ContentOut {
    /// 打开该类内容的下载页；`game_dir` 是当前生效的游戏目录。
    Download {
        game_dir: PathBuf,
        kind: ContentType,
    },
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
    /// 打开该类内容的在线下载页。
    Download,
    /// 检查并升级所有可升级内容。
    UpgradeAll,
    /// 列表行的功能按钮。
    ListOut(ContentListOut),
    /// 某个范围的检查更新完成。
    UpgradeChecked {
        scope: UpgradeScope,
        result: Result<UpgradeCheck, String>,
    },
    /// 升级确认对话框的结果。
    UpgradeDialogOut(UpgradeDialogOut),
    /// 内容详情对话框的结果。
    DetailOut {
        path: PathBuf,
        out: ContentDetailOut,
    },
    /// 详情对话框的静默更新检查完成，结果供点击升级时复用。
    DetailUpdate {
        path: PathBuf,
        update: AvailableUpdate,
    },
    /// 禁用 / 启用文件重命名完成。
    Toggled {
        action: &'static str,
        title: String,
        result: Result<(), String>,
    },
    /// 升级任务完成。
    UpgradeDone {
        count: usize,
        cleanup_error: Option<String>,
    },
    /// 升级任务失败或取消；`rollback_error` 是清理未完成新文件时的错误。
    UpgradeFailed {
        error: String,
        rollback_error: Option<String>,
    },
    /// 重新计算游戏目录并扫描。
    Reload,
    /// 后台扫描完成；`generation` 用于丢弃旧请求的结果。
    Loaded {
        generation: u64,
        result: Result<Rows, String>,
    },
    /// 实例改名了，游戏目录可能跟着变。
    Renamed(String),
}

/// 一次扫描的结果，行已经按展示顺序排好。
#[derive(Debug)]
pub(crate) struct Rows {
    items: Vec<ContentListEntry>,
    infos: Vec<RowInfo>,
    installed: InstalledIndex,
    cache: ContentCache,
}

/// 一行的本地文件信息，供详情展示、禁用 / 启用与升级使用。
#[derive(Debug, Clone)]
struct RowInfo {
    path: PathBuf,
    disabled: bool,
    /// 各平台的在线识别结果，按提供方注册顺序排列。
    identified: Vec<IdentifiedVersion>,
    /// 首个识别结果对应的项目摘要，供升级候选与默认展示使用。
    summary: Option<ProjectSummary>,
    title: String,
    version: Option<String>,
    description: String,
    icon: Option<Vec<u8>>,
    icon_url: Option<String>,
    links: Vec<PlatformLink>,
}

/// 详情对话框里展示的一个平台项目页链接。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PlatformLink {
    pub(crate) provider: ProviderId,
    pub(crate) url: String,
}

/// 详情对话框控制器及其对应的本地文件路径。
struct DetailState {
    controller: Controller<ContentDetailDialog>,
    path: PathBuf,
    /// 静默更新检查已发现的结果；点击升级时交给检查任务复用。
    update: Option<AvailableUpdate>,
    /// 打开详情后静默检查更新的后台任务；关闭或升级时随状态一起中止。
    _update_check: Option<TaskGuard>,
}

/// 跨重扫保留的在线结果：内容识别按 SHA1 缓存，项目摘要按项目缓存。
#[derive(Debug, Clone, Default)]
struct ContentCache {
    identifications: HashMap<String, Vec<IdentifiedVersion>>,
    summaries: HashMap<ProjectRef, ProjectSummary>,
}

impl ContentCache {
    /// 只给缓存里没有的新哈希请求在线识别；同一哈希的多个文件只请求一次。
    fn pending_identifications(&self, contents: &[LocalContent]) -> Vec<(PathBuf, String)> {
        let mut pending: Vec<(PathBuf, String)> = Vec::new();
        let mut seen = HashSet::new();
        for content in contents {
            if content.sha1.is_empty()
                || self.identifications.contains_key(&content.sha1)
                || !seen.insert(content.sha1.clone())
            {
                continue;
            }
            pending.push((content.path.clone(), content.sha1.clone()));
        }
        pending
    }

    async fn identify(&mut self, providers: &Providers, pending: Vec<(PathBuf, String)>) {
        if pending.is_empty() {
            return;
        }
        let mut by_path: HashMap<PathBuf, Vec<IdentifiedVersion>> = HashMap::new();
        for file in providers.identify(&pending).await {
            by_path.entry(file.path).or_default().push(file.version);
        }
        for (path, sha1) in pending {
            let identified = by_path.remove(&path).unwrap_or_default();
            self.identifications.insert(sha1, identified);
        }
    }

    /// 只请求缓存里还没有的项目摘要。
    fn missing_projects(&self, installed: &[InstalledContent]) -> Vec<ProjectRef> {
        let mut missing = Vec::new();
        for item in installed {
            for version in &item.identified {
                if !self.summaries.contains_key(&version.project)
                    && !missing.contains(&version.project)
                {
                    missing.push(version.project.clone());
                }
            }
        }
        missing
    }

    async fn fetch_summaries(&mut self, providers: &Providers, installed: &[InstalledContent]) {
        let missing = self.missing_projects(installed);
        if missing.is_empty() {
            return;
        }
        self.summaries.extend(providers.projects(&missing).await);
    }

    fn installed_summaries(
        &self,
        installed: &[InstalledContent],
    ) -> HashMap<ProjectRef, ProjectSummary> {
        let mut out = HashMap::new();
        for item in installed {
            for version in &item.identified {
                if let Some(summary) = self.summaries.get(&version.project) {
                    out.entry(version.project.clone())
                        .or_insert_with(|| summary.clone());
                }
            }
        }
        out
    }
}

/// 一次检查更新覆盖的范围。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpgradeScope {
    All,
    Row(ProjectRef),
}

/// 正在进行的检查任务与其等待任务守卫。
struct UpgradeCheckTask {
    scope: UpgradeScope,
    _guard: TaskGuard,
}

pub(crate) struct ContentPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    page_toast: PageToast,
    root_path: PathBuf,
    name: String,
    spec: ContentSpec,
    /// 当前生效的游戏目录：版本隔离开启时是实例目录，否则是 root。
    game_dir: PathBuf,
    /// 版本隔离是否开启；关闭时只能管理共享目录，依赖 MC 版本的功能不可用。
    isolated: bool,
    source: Source,
    providers: Arc<Providers>,
    list: Controller<ContentList>,
    upgrade_all_button: gtk::Button,
    refresh_indicator: gtk::Box,
    rows: Vec<RowInfo>,
    /// 最近一次扫描得到的已装内容索引，升级规划复用它避免重新扫描。
    installed: InstalledIndex,
    /// 上次扫描得到的在线识别与项目摘要，重扫时只补新增内容。
    cache: ContentCache,
    has_items: bool,
    /// 页面当前是否显示；隐藏时忽略后台触发的重扫。
    visible: bool,
    /// 首次扫描还没完成；列表为空时用它显示载入状态。
    loading: bool,
    /// 内容目录在隐藏期间变过，下次显示时重新扫描。
    stale: bool,
    error: Option<String>,
    generation: u64,
    watch_task: Option<TaskGuard>,
    /// 当前扫描任务；重扫或页面销毁时中止。
    reload_task: Option<TaskGuard>,
    /// 正在进行的检查更新任务；行检查可并行，全部检查占用所有行。
    upgrade_checks: Vec<UpgradeCheckTask>,
    /// 禁用 / 启用文件重命名进行中。
    toggle_pending: bool,
    /// 已提交升级任务，下载完成前不再接受新的升级 / 禁用操作。
    upgrade_running: bool,
    upgrade_dialog: Option<Controller<UpgradeDialog>>,
    upgrade_plan: Option<UpgradePlan>,
    /// 已打开的内容详情对话框。
    detail_dialog: Option<DetailState>,
    /// 已有确认框时暂存的检查结果，关闭后再依次展示。
    pending_checks: VecDeque<UpgradeCheck>,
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
    type Output = ContentOut;

    view! {
        gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_vexpand: true,

            #[local_ref]
            isolation_banner -> adw::Banner {
                set_margin_top: 12,
                set_margin_start: 12,
                set_margin_end: 12,

                #[watch]
                set_revealed: !model.isolated,
            },

            gtk::Overlay {
                set_vexpand: true,

                adw::PreferencesPage {
                    #[local_ref]
                    list_group -> adw::PreferencesGroup {},
                },

                // 列表为空时叠在页面下方显示空状态；标题与操作按钮仍由
                // PreferencesGroup 正常渲染并随列表一起滚动。
                add_overlay = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_margin_top: 64,
                    #[watch]
                    set_visible: model.loading && !model.has_items,

                    adw::Spinner {
                        set_valign: gtk::Align::Center,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        set_label: "正在读取…",
                    },
                },

                add_overlay = &adw::StatusPage {
                    set_margin_top: 64,
                    set_valign: gtk::Align::Fill,
                    #[watch]
                    set_visible: !model.loading && !model.has_items,
                    #[watch]
                    set_icon_name: Some(model.empty_icon()),
                    #[watch]
                    set_title: model.empty_title(),
                    #[watch]
                    set_description: model.empty_description(),
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let ContentInit {
            root_path,
            name,
            spec,
            shell,
            page_toast,
        } = init;
        let config = config_store::store().config();
        let (game_dir, isolated) = {
            let config = config.read();
            effective_game_dir(&config, &root_path, &name)
        };

        let (source, providers) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let (providers, _) = content_providers(&source, curseforge_api_key.as_deref());
            (source, providers)
        };

        let download = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("folder-download-symbolic")
                    .label(content_install_label(spec.kind))
                    .build(),
            )
            .tooltip_text(content_install_label(spec.kind))
            .valign(gtk::Align::Center)
            .build();
        download.add_css_class("flat");
        download.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(ContentMsg::Download)
        });
        let upgrade_all = gtk::Button::builder()
            .child(
                &adw::ButtonContent::builder()
                    .icon_name("software-update-available-symbolic")
                    .label("检查更新")
                    .build(),
            )
            .tooltip_text("检查所有内容的更新")
            .valign(gtk::Align::Center)
            .build();
        upgrade_all.add_css_class("flat");
        upgrade_all.set_sensitive(false);
        upgrade_all.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(ContentMsg::UpgradeAll)
        });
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
        let refresh_indicator = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(6)
            .valign(gtk::Align::Center)
            .visible(false)
            .build();
        refresh_indicator.append(&adw::Spinner::new());
        let refresh_label = gtk::Label::new(Some("正在刷新…"));
        refresh_label.add_css_class("dim-label");
        refresh_label.add_css_class("caption");
        refresh_indicator.append(&refresh_label);

        let header_suffix = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        header_suffix.append(&refresh_indicator);
        header_suffix.append(&download);
        header_suffix.append(&upgrade_all);
        header_suffix.append(&open_folder);
        let upgrade_all_button = upgrade_all;

        let concurrency = config.read().download.max_connections.max(1);
        let list = ContentList::builder()
            .launch(ContentListInit {
                activatable: true,
                show_toggle: true,
                source: source.clone(),
                icons: icon_cache(),
                concurrency,
            })
            .forward(sender.input_sender(), ContentMsg::ListOut);
        list.widget().set_title(spec.title);
        list.widget().set_description(Some(spec.description));
        list.widget().set_header_suffix(Some(&header_suffix));

        let isolation_banner = adw::Banner::builder()
            .title("版本隔离未开启，开启后可使用完整功能。")
            .build();

        let mut model = Self {
            config,
            shell,
            page_toast,
            root_path,
            name,
            spec,
            game_dir,
            isolated,
            source,
            providers,
            list,
            upgrade_all_button,
            refresh_indicator,
            rows: Vec::new(),
            installed: InstalledIndex::default(),
            cache: ContentCache::default(),
            has_items: false,
            visible: false,
            loading: true,
            stale: true,
            error: None,
            generation: 0,
            watch_task: None,
            reload_task: None,
            upgrade_checks: Vec::new(),
            toggle_pending: false,
            upgrade_running: false,
            upgrade_dialog: None,
            upgrade_plan: None,
            detail_dialog: None,
            pending_checks: VecDeque::new(),
        };
        let list_group = model.list.widget().clone();
        let widgets = view_output!();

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
            ContentMsg::Download => {
                let _ = sender.output(ContentOut::Download {
                    game_dir: self.game_dir.clone(),
                    kind: self.spec.kind,
                });
            }
            ContentMsg::Shown => {
                self.visible = true;
                // 版本隔离可能在「启动」页改过，这里同步一次；目录变了才重扫。
                let (game_dir, isolated) = {
                    let config = self.config.read();
                    effective_game_dir(&config, &self.root_path, &self.name)
                };
                if isolated != self.isolated || game_dir != self.game_dir {
                    self.isolated = isolated;
                    self.stale = true;
                }
                // 上次扫描失败后，下次显示时再试一次。
                if self.error.is_some() {
                    self.stale = true;
                }
            }
            ContentMsg::Hidden => self.visible = false,
            ContentMsg::OpenFolder => self.open_folder(),
            ContentMsg::UpgradeAll => self.upgrade_all(&sender),
            ContentMsg::ListOut(out) => match out {
                ContentListOut::Activated(index) => self.open_detail(index, &sender),
                ContentListOut::Action {
                    index,
                    action: ContentAction::ToggleDisabled,
                } => self.toggle_disabled(index, &sender),
                ContentListOut::NearEnd => {}
            },
            ContentMsg::UpgradeChecked { scope, result } => {
                if let Some(position) = self
                    .upgrade_checks
                    .iter()
                    .position(|task| task.scope == scope)
                {
                    self.upgrade_checks.remove(position);
                    match result {
                        Err(err) => {
                            let text = if is_cancelled_error(&err) {
                                "检查更新已取消".to_string()
                            } else {
                                format!("检查更新失败：{err}")
                            };
                            self.shell.page_toast(&self.page_toast, &text);
                        }
                        Ok(check) => self.handle_upgrade_check(check, &sender),
                    }
                }
            }
            ContentMsg::UpgradeDialogOut(out) => match out {
                UpgradeDialogOut::Confirmed => self.submit_upgrade(&sender),
                UpgradeDialogOut::Closed => {
                    self.upgrade_dialog = None;
                    self.upgrade_plan = None;
                    if !self.upgrade_running
                        && let Some(next) = self.pending_checks.pop_front()
                    {
                        self.show_upgrade_dialog(next, &sender);
                    }
                }
            },
            ContentMsg::DetailOut { path, out } => match out {
                ContentDetailOut::Upgrade => {
                    let cached_update = self.detail_dialog.as_ref().and_then(|detail| {
                        (detail.path == path)
                            .then(|| detail.update.clone())
                            .flatten()
                    });
                    if let Some(index) = self.rows.iter().position(|row| row.path == path) {
                        self.upgrade_one(index, cached_update, &sender);
                    } else {
                        self.shell
                            .page_toast(&self.page_toast, "内容已变化，请重新打开");
                    }
                }
                ContentDetailOut::Closed => {
                    if self
                        .detail_dialog
                        .as_ref()
                        .is_some_and(|detail| detail.path == path)
                    {
                        self.detail_dialog = None;
                    }
                }
            },
            ContentMsg::DetailUpdate { path, update } => {
                if let Some(detail) = self.detail_dialog.as_mut()
                    && detail.path == path
                {
                    detail.update = Some(update);
                }
            }
            ContentMsg::Toggled {
                action,
                title,
                result,
            } => {
                match result {
                    Ok(()) => self
                        .shell
                        .page_toast(&self.page_toast, &format!("已{action} {title}")),
                    Err(err) => self
                        .shell
                        .page_toast(&self.page_toast, &format!("{action}失败：{err}")),
                }
                self.toggle_pending = false;
                self.stale = true;
            }
            ContentMsg::UpgradeDone {
                count,
                cleanup_error,
            } => {
                self.upgrade_running = false;
                match cleanup_error {
                    Some(err) => self.shell.page_toast(
                        &self.page_toast,
                        &format!("升级完成，但移除旧文件失败：{err}"),
                    ),
                    None => self
                        .shell
                        .page_toast(&self.page_toast, &format!("已升级 {count} 项内容")),
                }
                self.stale = true;
            }
            ContentMsg::UpgradeFailed {
                error,
                rollback_error,
            } => {
                self.upgrade_running = false;
                let text = match (is_cancelled_error(&error), rollback_error) {
                    (true, Some(err)) => format!("升级已取消，但清理未完成文件失败：{err}"),
                    (true, None) => "升级已取消".to_string(),
                    (false, Some(err)) => format!("升级失败：{error}；清理未完成文件失败：{err}"),
                    (false, None) => format!("升级失败：{error}"),
                };
                self.shell.page_toast(&self.page_toast, &text);
                self.stale = true;
            }
            ContentMsg::Reload => self.stale = true,
            ContentMsg::Loaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.reload_task = None;
                self.loading = false;
                match result {
                    Ok(rows) => {
                        self.error = None;
                        self.apply_rows(rows);
                    }
                    // StatusPage 的描述按 Pango 标记解析，错误里的路径可能含 `&`。
                    Err(err) => {
                        self.stale = false;
                        self.error = Some(glib::markup_escape_text(&err).to_string());
                    }
                }
            }
            ContentMsg::Renamed(name) => {
                self.name = name;
                self.stale = true;
            }
        }
        self.reload_if_idle(&sender);
        self.sync_upgrade_controls();
    }
}

impl ContentPage {
    /// 重算游戏目录并扫描；目录变了就换监听目标。
    fn reload(&mut self, sender: &ComponentSender<Self>) {
        self.stale = false;
        let (game_dir, isolated) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.root_path, &self.name)
        };
        self.isolated = isolated;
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
        let providers = Arc::clone(&self.providers);
        let mut cache = self.cache.clone();
        let sender = sender.clone();

        let task = relm4::spawn(async move {
            // 哈希识别和项目摘要在载入阶段一次取完；列表出现时名称、描述和版本已是最终值，
            // 只有图标随后按可视范围补。重扫时缓存命中旧文件，只请求新增或变更的内容。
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
            let pending = cache.pending_identifications(&contents);
            cache.identify(&providers, pending).await;
            let installed: Vec<InstalledContent> = contents
                .into_iter()
                .map(|content| {
                    let identified = if content.sha1.is_empty() {
                        Vec::new()
                    } else {
                        cache
                            .identifications
                            .get(&content.sha1)
                            .cloned()
                            .unwrap_or_default()
                    };
                    InstalledContent {
                        content,
                        identified,
                    }
                })
                .collect();
            cache.fetch_summaries(&providers, &installed).await;
            let summaries = cache.installed_summaries(&installed);
            let installed_index = InstalledIndex::from_scanned(&installed, &summaries);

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

            let result = decode_entries(entries).await.map(|items| Rows {
                items,
                infos,
                installed: installed_index,
                cache,
            });
            let _ = sender
                .input_sender()
                .send(ContentMsg::Loaded { generation, result });
        });
        self.reload_task = Some(TaskGuard(task));
    }

    fn apply_rows(&mut self, rows: Rows) {
        let Rows {
            items,
            infos,
            installed,
            cache,
        } = rows;
        self.has_items = !items.is_empty();
        self.rows = infos;
        self.installed = installed;
        self.cache = cache;
        let _ = self.list.sender().send(ContentListMsg::SetItems(items));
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
        let (game_dir, _) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.root_path, &self.name)
        };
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
            content_icon_name(self.spec.kind)
        }
    }

    fn empty_title(&self) -> &'static str {
        if self.error.is_some() {
            "无法读取内容目录"
        } else {
            self.spec.empty_title
        }
    }

    fn empty_description(&self) -> Option<&str> {
        self.error.as_deref()
    }

    fn reload_if_idle(&mut self, sender: &ComponentSender<Self>) {
        if !self.stale || !self.visible || self.upgrade_flow_active() || self.reload_task.is_some()
        {
            return;
        }
        self.reload(sender);
    }

    fn upgrade_flow_active(&self) -> bool {
        self.toggle_pending
            || !self.upgrade_checks.is_empty()
            || self.upgrade_running
            || self.upgrade_dialog.is_some()
            || !self.pending_checks.is_empty()
    }

    fn open_detail(&mut self, index: usize, sender: &ComponentSender<Self>) {
        if self.detail_dialog.is_some() {
            return;
        }
        let Some(row) = self.rows.get(index).cloned() else {
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let filename = row
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let primary = row.identified.first().cloned();
        let upgrade_enabled = self.row_upgrade_enabled(&row);
        let path = row.path.clone();
        let forward_path = path.clone();
        let controller = ContentDetailDialog::builder()
            .launch(ContentDetailInit {
                window,
                title: row.title,
                version: row.version,
                description: row.description,
                filename,
                disabled: row.disabled,
                icon: row.icon,
                icon_url: row.icon_url,
                icon_name: content_icon_name(self.spec.kind),
                links: row.links,
                upgrade_enabled,
                source: self.source.clone(),
                icons: icon_cache(),
            })
            .forward(sender.input_sender(), move |out| ContentMsg::DetailOut {
                path: forward_path.clone(),
                out,
            });
        let detail_input = controller.sender().clone();
        let check_path = path.clone();
        let page_input = sender.input_sender().clone();
        let update_check = primary.map(|identified| {
            let providers = Arc::clone(&self.providers);
            let kind = self.spec.kind;
            let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
            TaskGuard(relm4::spawn(async move {
                if let Ok(Some(update)) =
                    upgrade::check_available_update(&providers, kind, reference, identified).await
                {
                    let text = format!("{} → {}", update.current_version, update.new_version);
                    let _ = page_input.send(ContentMsg::DetailUpdate {
                        path: check_path,
                        update,
                    });
                    let _ = detail_input.send(ContentDetailMsg::UpdateFound(text));
                }
            }))
        });
        self.detail_dialog = Some(DetailState {
            controller,
            path,
            update: None,
            _update_check: update_check,
        });
    }

    fn upgrade_one(
        &mut self,
        index: usize,
        cached_update: Option<AvailableUpdate>,
        sender: &ComponentSender<Self>,
    ) {
        if self.loading {
            self.shell
                .page_toast(&self.page_toast, "正在读取内容，请稍候");
            return;
        }
        if self.toggle_pending {
            self.shell
                .page_toast(&self.page_toast, "正在处理内容，请稍候");
            return;
        }
        if self.upgrade_running {
            self.shell.page_toast(&self.page_toast, "正在升级，请稍候");
            return;
        }
        if self.upgrade_dialog.is_some() || !self.pending_checks.is_empty() {
            self.shell.page_toast(&self.page_toast, "请先处理升级确认");
            return;
        }
        let Some(row) = self.rows.get(index) else {
            return;
        };
        let Some(candidate) = candidate_from_row(row) else {
            self.shell
                .page_toast(&self.page_toast, "无法在线识别该内容，无法升级");
            return;
        };
        let project = candidate.identified.project.clone();
        let task_name = format!("检查 {} 更新", row.title);
        self.start_upgrade_check(
            vec![candidate],
            task_name,
            UpgradeScope::Row(project),
            cached_update,
            sender,
        );
    }

    fn upgrade_all(&mut self, sender: &ComponentSender<Self>) {
        if self.loading {
            return;
        }
        if self.toggle_pending {
            self.shell
                .page_toast(&self.page_toast, "正在处理内容，请稍候");
            return;
        }
        if self.upgrade_running {
            self.shell.page_toast(&self.page_toast, "正在升级，请稍候");
            return;
        }
        if self.upgrade_dialog.is_some() || !self.pending_checks.is_empty() {
            self.shell.page_toast(&self.page_toast, "请先处理升级确认");
            return;
        }
        if !self.upgrade_checks.is_empty() {
            self.shell
                .page_toast(&self.page_toast, "正在检查更新，请稍候");
            return;
        }
        let candidates: Vec<UpgradeCandidate> =
            self.rows.iter().filter_map(candidate_from_row).collect();
        if candidates.is_empty() {
            let text = if self.rows.is_empty() {
                "没有可升级的内容"
            } else {
                "没有可在线识别的内容，无法升级"
            };
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        let task_name = format!(
            "检查 {} {}更新",
            self.name,
            content_kind_label(self.spec.kind)
        );
        self.start_upgrade_check(candidates, task_name, UpgradeScope::All, None, sender);
    }

    fn start_upgrade_check(
        &mut self,
        candidates: Vec<UpgradeCandidate>,
        task_name: String,
        scope: UpgradeScope,
        cached_update: Option<AvailableUpdate>,
        sender: &ComponentSender<Self>,
    ) {
        if self.loading {
            self.shell
                .page_toast(&self.page_toast, "正在读取内容，请稍候");
            return;
        }
        if self.toggle_pending {
            self.shell
                .page_toast(&self.page_toast, "正在处理内容，请稍候");
            return;
        }
        if self.upgrade_running {
            self.shell.page_toast(&self.page_toast, "正在升级，请稍候");
            return;
        }
        if self.upgrade_dialog.is_some() || !self.pending_checks.is_empty() {
            self.shell.page_toast(&self.page_toast, "请先处理升级确认");
            return;
        }
        let conflict = self
            .upgrade_checks
            .iter()
            .any(|task| match (&task.scope, &scope) {
                (UpgradeScope::All, _) | (_, UpgradeScope::All) => true,
                (UpgradeScope::Row(left), UpgradeScope::Row(right)) => left == right,
            });
        if conflict {
            self.shell
                .page_toast(&self.page_toast, "正在检查更新，请稍候");
            return;
        }
        let kind = self.spec.kind;
        let install_dir = self.game_dir.join(kind.dir());
        let concurrency = self.config.read().download.max_connections.max(1);
        let installed = self.installed.clone();
        let graph = match upgrade::check_upgrades_task(upgrade::CheckUpgradesInit {
            providers: Arc::clone(&self.providers),
            kind,
            install_dir,
            installed,
            candidates,
            reference: VersionRef::new(self.root_path.clone(), self.name.clone()),
            task_name: task_name.clone(),
            concurrency,
            cached_update,
        }) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法检查更新：{err:#}"));
                return;
            }
        };
        let handle = self.shell.run(task_name, graph);
        let input = sender.input_sender().clone();
        let task_scope = scope.clone();
        let task = relm4::spawn(async move {
            let result = match handle.finished().await {
                Ok(check) => Ok((*check).clone()),
                Err(err) => Err(err),
            };
            let _ = input.send(ContentMsg::UpgradeChecked {
                scope: task_scope,
                result,
            });
        });
        self.upgrade_checks.push(UpgradeCheckTask {
            scope,
            _guard: TaskGuard(task),
        });
    }

    fn handle_upgrade_check(&mut self, check: UpgradeCheck, sender: &ComponentSender<Self>) {
        if !check.errors.is_empty() {
            self.shell
                .page_toast(&self.page_toast, &summarize_check_errors(&check.errors));
        }
        if check.plan.roots.is_empty() {
            if check.errors.is_empty() {
                let text = if check.checks == 0 {
                    "没有可升级的内容"
                } else {
                    "所有内容都是最新版本"
                };
                self.shell.page_toast(&self.page_toast, text);
            }
            return;
        }
        if self.upgrade_running {
            return;
        }
        if self.upgrade_dialog.is_some() {
            self.pending_checks.push_back(check);
            return;
        }
        self.show_upgrade_dialog(check, sender);
    }

    fn show_upgrade_dialog(&mut self, check: UpgradeCheck, sender: &ComponentSender<Self>) {
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let controller = UpgradeDialog::builder()
            .launch(UpgradeDialogInit {
                window,
                plan: check.plan.clone(),
                kind: self.spec.kind,
                source: self.source.clone(),
                icons: icon_cache(),
            })
            .forward(sender.input_sender(), ContentMsg::UpgradeDialogOut);
        self.upgrade_plan = Some(check.plan);
        self.upgrade_dialog = Some(controller);
    }

    fn submit_upgrade(&mut self, sender: &ComponentSender<Self>) {
        let Some(plan) = self.upgrade_plan.take() else {
            return;
        };
        let install_dir = self.game_dir.join(self.spec.kind.dir());
        let targets = match plan.download_targets(&install_dir) {
            Ok(targets) => targets,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let rollback: Vec<PathBuf> = targets
            .iter()
            .filter(|path| std::fs::symlink_metadata(path).is_err())
            .cloned()
            .collect();
        let curseforge_api_key = {
            let config = self.config.read();
            effective_api_key(config.download.curseforge_api_key()).map(str::to_owned)
        };
        let items = match upgrade::download_items(
            &plan,
            targets,
            &self.source,
            curseforge_api_key.as_deref(),
        ) {
            Ok(items) => items,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let game = self.config.read().game_files_options(self.source.clone());
        let count = plan.roots.len();
        let task_name = format!("升级 {count} 个{}", content_kind_label(self.spec.kind));
        let graph = match download_task(game, items, task_name.clone()) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法提交升级：{err:#}"));
                return;
            }
        };
        let handle = self.shell.run(task_name, graph);
        let cleanup = plan.cleanup_paths();
        let input = sender.input_sender().clone();
        self.pending_checks.clear();
        self.upgrade_checks.clear();
        self.upgrade_running = true;
        self.shell.open_tasks();
        self.shell.page_toast(&self.page_toast, "已提交升级任务");
        relm4::spawn(async move {
            match handle.finished().await {
                Ok(_) => {
                    let cleanup_error = remove_paths(&cleanup).await.err();
                    let _ = input.send(ContentMsg::UpgradeDone {
                        count,
                        cleanup_error,
                    });
                }
                Err(error) => {
                    let rollback_error = remove_paths(&rollback).await.err();
                    let _ = input.send(ContentMsg::UpgradeFailed {
                        error,
                        rollback_error,
                    });
                }
            }
        });
    }

    fn toggle_disabled(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(row) = self.rows.get(index).cloned() else {
            return;
        };
        if self.loading || self.upgrade_flow_active() {
            self.revert_toggle(index, row.disabled);
            let text = if self.upgrade_running {
                "正在升级，请稍候"
            } else if self.toggle_pending {
                "正在处理内容，请稍候"
            } else if !self.upgrade_checks.is_empty() {
                "正在检查更新，请稍候"
            } else {
                "正在处理升级确认，请稍候"
            };
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        let target = match toggled_path(&row.path) {
            Ok(target) => target,
            Err(err) => {
                self.revert_toggle(index, row.disabled);
                self.shell.page_toast(&self.page_toast, &err);
                return;
            }
        };
        let action = if row.disabled { "启用" } else { "禁用" };
        let title = row.title.clone();
        let path = row.path;
        self.toggle_pending = true;
        let input = sender.input_sender().clone();
        relm4::spawn(async move {
            let result = async {
                match tokio::fs::try_exists(&target).await {
                    Ok(true) => return Err(format!("目标已存在：{}", target.display())),
                    Ok(false) => {}
                    Err(err) => return Err(format!("{}：{err}", target.display())),
                }
                tokio::fs::rename(&path, &target)
                    .await
                    .map_err(|err| format!("{}：{err}", path.display()))
            }
            .await;
            let _ = input.send(ContentMsg::Toggled {
                action,
                title,
                result,
            });
        });
    }

    fn revert_toggle(&self, index: usize, disabled: bool) {
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetDisabled { index, disabled });
    }

    fn sync_upgrade_controls(&self) {
        self.refresh_indicator
            .set_visible(self.loading && self.has_items);
        let global_blocked = self.global_blocked();
        let all_check = self
            .upgrade_checks
            .iter()
            .any(|task| task.scope == UpgradeScope::All);
        self.upgrade_all_button
            .set_sensitive(!global_blocked && self.upgrade_checks.is_empty());
        let row_enabled: Vec<bool> = self
            .rows
            .iter()
            .map(|row| {
                if global_blocked || all_check {
                    return false;
                }
                let Some(identified) = row.identified.first() else {
                    return true;
                };
                !self.upgrade_checks.iter().any(|task| {
                    matches!(&task.scope, UpgradeScope::Row(project) if project == &identified.project)
                })
            })
            .collect();
        let toggle_enabled = !global_blocked && self.upgrade_checks.is_empty();
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetToggleEnabled(toggle_enabled));
        if let Some(detail) = &self.detail_dialog {
            let enabled = self
                .rows
                .iter()
                .position(|row| row.path == detail.path)
                .and_then(|index| row_enabled.get(index).copied())
                .unwrap_or(false);
            let _ = detail
                .controller
                .sender()
                .send(ContentDetailMsg::SetUpgradeEnabled(enabled));
        }
    }

    fn global_blocked(&self) -> bool {
        self.loading
            || self.toggle_pending
            || self.upgrade_running
            || self.upgrade_dialog.is_some()
            || !self.pending_checks.is_empty()
    }

    fn row_upgrade_enabled(&self, row: &RowInfo) -> bool {
        if self.global_blocked()
            || self
                .upgrade_checks
                .iter()
                .any(|task| task.scope == UpgradeScope::All)
        {
            return false;
        }
        let Some(identified) = row.identified.first() else {
            return true;
        };
        !self.upgrade_checks.iter().any(|task| {
            matches!(&task.scope, UpgradeScope::Row(project) if project == &identified.project)
        })
    }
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

fn candidate_from_row(row: &RowInfo) -> Option<UpgradeCandidate> {
    Some(UpgradeCandidate {
        path: row.path.clone(),
        disabled: row.disabled,
        identified: row.identified.first().cloned()?,
        summary: row.summary.clone(),
        title: row.title.clone(),
    })
}

fn is_cancelled_error(error: &str) -> bool {
    error.contains("任务已取消")
}

fn summarize_check_errors(errors: &[String]) -> String {
    if errors.len() == 1 {
        format!("检查更新失败：{}", errors[0])
    } else {
        format!("{} 项检查更新失败：{}", errors.len(), errors[0])
    }
}

/// 在文件名 / 目录名末尾切换 `.disabled`；目标已存在时拒绝覆盖。
fn toggled_path(path: &Path) -> Result<PathBuf, String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| "文件名不是有效 UTF-8".to_string())?;
    let target = path.with_file_name(toggled_name(name));
    if std::fs::symlink_metadata(&target).is_ok() {
        return Err(format!("目标已存在：{}", target.display()));
    }
    Ok(target)
}

fn toggled_name(name: &str) -> String {
    match name.strip_suffix(".disabled") {
        Some(stem) => stem.to_string(),
        None => format!("{name}.disabled"),
    }
}

async fn remove_paths(paths: &[PathBuf]) -> Result<(), String> {
    for path in paths {
        let metadata = match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => metadata,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("{}：{err}", path.display())),
        };
        let result = if metadata.is_dir() {
            tokio::fs::remove_dir_all(path).await
        } else {
            tokio::fs::remove_file(path).await
        };
        if let Err(err) = result {
            return Err(format!("{}：{err}", path.display()));
        }
    }
    Ok(())
}

/// 实例生效的游戏目录，和启动流程使用同一套版本隔离规则。
pub(crate) fn effective_game_dir(config: &Config, root: &Path, name: &str) -> (PathBuf, bool) {
    let isolated = config
        .load_instance_sync(root, name)
        .launch
        .version_isolation;
    let dir = if isolated {
        version_dir(root, name)
    } else {
        root.to_path_buf()
    };
    (dir, isolated)
}

/// 一个内容文件整理后的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentEntry {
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
    relm4::spawn_blocking(move || decode_rows(entries))
        .await
        .map_err(|err| format!("图标解码任务崩溃：{err}"))
}

/// 内容目录的监听策略。
struct ContentWatch {
    dir: PathBuf,
    spec: ContentSpec,
}

impl WatchPolicy for ContentWatch {
    fn dirs(&self) -> BTreeSet<PathBuf> {
        nearest_existing(&self.dir).into_iter().collect()
    }

    fn accepts(&self, event: &Event) -> bool {
        event_changes_content(event, &self.dir, self.spec)
    }
}

/// 监听内容目录；目录还不存在时监听最近存在的祖先，等它出现后再换过去。
async fn watch_content(
    content_dir: PathBuf,
    spec: ContentSpec,
    sender: ComponentSender<ContentPage>,
) {
    let policy = ContentWatch {
        dir: content_dir,
        spec,
    };
    let mut watcher = match DirWatcher::new(RELOAD_DELAY, policy) {
        Ok(watcher) => watcher,
        Err(_) => return,
    };

    loop {
        match watcher.next_change().await {
            Ok(()) => {
                if sender.input_sender().send(ContentMsg::Reload).is_err() {
                    break;
                }
            }
            Err(_) => return,
        }
    }
}

/// 只关心内容目录本身及其直接子项里的内容文件：增删、重命名或整体重写。
/// 下载过程中的 `.part` 等临时文件不会触发重扫。
fn event_changes_content(event: &Event, content_dir: &Path, spec: ContentSpec) -> bool {
    let touches_content = event.paths.iter().any(|path| {
        path == content_dir
            || (path.parent() == Some(content_dir)
                && path
                    .file_name()
                    .is_some_and(|name| is_content_entry_name(&name.to_string_lossy(), spec)))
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

/// 目录包在删除事件里已经看不到目录本身，无法只靠扩展名区分，因此这类内容只排除临时文件。
fn is_content_entry_name(name: &str, spec: ContentSpec) -> bool {
    if spec.directories {
        !name.starts_with('.') && !name.ends_with(".part") && !name.ends_with(".tmp")
    } else {
        is_content_file_name(name, spec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::{Loader, LocalEntry, ProviderId};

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

    fn spec() -> ContentSpec {
        ContentSpec {
            kind: ContentType::Mod,
            title: "已安装的模组",
            description: "管理实例已安装的模组。",
            empty_title: "没有安装模组",
            extensions: &["jar"],
            directories: false,
        }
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
    fn disabled_suffix_toggles_between_file_name_and_suffix() {
        assert_eq!(toggled_name("example.jar"), "example.jar.disabled");
        assert_eq!(toggled_name("example.jar.disabled"), "example.jar");
        assert_eq!(toggled_name("Pack.disabled"), "Pack");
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

    fn content_with_hash(path: &str, sha1: &str) -> LocalContent {
        let mut content = content_at(path, Vec::new());
        content.sha1 = sha1.to_string();
        content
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
    fn cache_only_identifies_new_hashes() {
        let mut cache = ContentCache::default();
        cache.identifications.insert("aa".to_string(), Vec::new());
        let contents = vec![
            content_with_hash("/mods/a.jar", "aa"),
            content_with_hash("/mods/b.jar", "bb"),
            content_with_hash("/mods/c.jar", "bb"),
            content_with_hash("/mods/dir.zip", ""),
        ];

        assert_eq!(
            cache.pending_identifications(&contents),
            vec![(PathBuf::from("/mods/b.jar"), "bb".to_string())]
        );
    }

    #[test]
    fn cache_only_fetches_missing_project_summaries() {
        let cached = ProjectRef::new(ProviderId::Modrinth, "cached");
        let new = ProjectRef::new(ProviderId::CurseForge, "42");
        let mut cache = ContentCache::default();
        cache.summaries.insert(
            cached.clone(),
            ProjectSummary {
                project: cached.clone(),
                slug: "cached".to_string(),
                page_url: String::new(),
                name: "Cached".to_string(),
                description: String::new(),
                categories: Vec::new(),
                loaders: Vec::new(),
                icon_url: None,
                kind: ContentType::Mod,
                downloads: 1,
            },
        );
        let installed = vec![
            InstalledContent {
                content: content_with_hash("/mods/a.jar", "aa"),
                identified: vec![identified(&cached, "1.0.0")],
            },
            InstalledContent {
                content: content_with_hash("/mods/b.jar", "bb"),
                identified: vec![identified(&new, "2.0.0")],
            },
            InstalledContent {
                content: content_with_hash("/mods/c.jar", "cc"),
                identified: vec![identified(&new, "2.0.0")],
            },
        ];

        assert_eq!(cache.missing_projects(&installed), vec![new]);
        let summaries = cache.installed_summaries(&installed);
        assert_eq!(summaries.len(), 1);
        assert!(summaries.contains_key(&cached));
    }

    #[test]
    fn watcher_only_cares_about_content_entries() {
        use notify::EventKind;
        use notify::event::CreateKind;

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
        let pack_spec = ContentSpec {
            kind: ContentType::ResourcePack,
            title: "已安装的资源包",
            description: "管理实例已安装的资源包。",
            empty_title: "没有安装资源包",
            extensions: &["zip"],
            directories: true,
        };
        let pack_dir = Event::new(EventKind::Create(CreateKind::Folder))
            .add_path(PathBuf::from("/game/resourcepacks/My.Pack"));
        let partial_pack = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/resourcepacks/pack.zip.part"));
        assert!(event_changes_content(&pack, packs, pack_spec));
        assert!(event_changes_content(&pack_dir, packs, pack_spec));
        assert!(!event_changes_content(&partial_pack, packs, pack_spec));
    }
}
