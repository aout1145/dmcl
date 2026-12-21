//! 实例设置页的通用内容管理分类：列出游戏目录里某一类内容。
//!
//! 模组、资源包、光影共用这一个页面，由 [`ContentType`] 决定目录、文件后缀和文案。
//! 本地内容库负责扫描、监听与扫描状态；文件操作模块负责禁用 / 启用与删除；详情、升级各自
//! 持有消息和状态，页面只做布局、分发与操作互斥协调。加载器检测与访问权限留在页面。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use dmcl_content::{ContentType, Providers};
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::Config;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::download::content::{
    content_icon_name, content_install_label, content_providers,
};
use crate::gui::gtk4::widgets::content_list::{
    ContentAction, ContentList, ContentListInit, ContentListMsg, ContentListOut,
};
use crate::gui::gtk4::widgets::online_icon::icon_cache;

mod detail;
mod files;
mod scan;
mod upgrade;

use detail::{DetailMsg, DetailOpen, DetailOutcome, DetailSession};
use files::{FileActions, FilesMsg, FilesOutcome};
use scan::ContentLibrary;
pub(crate) use scan::ScanMsg;
use upgrade::{UpgradeContext, UpgradeFlow, UpgradeMsg};

/// 功能模块向页面转发异步消息的统一回调类型。
pub(super) type Emit<M> = Arc<dyn Fn(M) + Send + Sync>;

pub(crate) struct ContentInit {
    pub root_path: PathBuf,
    pub name: String,
    pub spec: ContentSpec,
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
}

/// 一类内容的展示文案，由调用方传入；文件过滤规则由 `kind` 决定。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContentSpec {
    pub kind: ContentType,
    /// 分组标题。
    pub title: &'static str,
    /// 分组标题下的说明文字。
    pub description: &'static str,
    pub empty_title: &'static str,
}

/// 内容管理当前允许的操作。
///
/// 关闭版本隔离时所有类型禁用检查更新与升级，模组页还禁用安装；模组页未检测到
/// Fabric / Forge / NeoForge 时禁用安装与检查更新 / 升级。资源包与光影包不依赖加载器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentAccess {
    kind: ContentType,
    isolated: bool,
    /// 模组页为 `None` 表示正在检测，非模组页恒为 `Some(true)`。
    has_loader: Option<bool>,
}

impl ContentAccess {
    fn loader_ready(self) -> bool {
        self.kind != ContentType::Mod || self.has_loader == Some(true)
    }

    fn can_install(self) -> bool {
        self.kind != ContentType::Mod || self.isolated && self.has_loader == Some(true)
    }

    fn can_upgrade(self) -> bool {
        self.isolated && self.loader_ready()
    }
}

/// 内容管理页发给实例设置页的动作。
#[derive(Debug)]
pub(crate) enum ContentOut {
    /// 打开该类内容的下载页。
    Download { kind: ContentType },
}

/// 「内容管理」分类收到的页面级消息。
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
    /// 实例改名了，游戏目录可能跟着变。
    Renamed(String),
    /// 列表行的功能按钮。
    ListOut(ContentListOut),
    /// 本地内容库的扫描与监听结果。
    Scan(ScanMsg),
    /// 文件操作的结果。
    Files(FilesMsg),
    /// 升级流程的结果与请求。
    Upgrade(UpgradeMsg),
    /// 详情窗口的结果与静默更新检查。
    Detail(DetailMsg),
    /// 模组页的加载器检测完成。
    LoaderDetected { generation: u64, has_loader: bool },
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
    access: ContentAccess,
    source: Source,
    providers: Arc<Providers>,
    list: Controller<ContentList>,
    install_button: gtk::Button,
    upgrade_all_button: gtk::Button,
    refresh_indicator: gtk::Box,
    library: ContentLibrary,
    detail: DetailSession,
    files: FileActions,
    upgrade: UpgradeFlow,
    /// 加载器检测代次；只接受最新一次检测的结果。
    loader_generation: u64,
    loader_task: Option<TaskGuard>,
}

/// 组件里的后台任务；drop 时主动中止。
pub(super) struct TaskGuard(relm4::JoinHandle<()>);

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
                    set_visible: model.loading() && !model.has_items(),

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
                    set_visible: !model.loading() && !model.has_items(),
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
        let access = ContentAccess {
            kind: spec.kind,
            isolated,
            has_loader: if spec.kind == ContentType::Mod {
                None
            } else {
                Some(true)
            },
        };

        let (source, providers) = {
            let config = config.read();
            let source = config.download_source();
            let curseforge_api_key = config.download.curseforge_api_key().map(str::to_owned);
            let providers = content_providers(&source, curseforge_api_key.as_deref());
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
            .sensitive(access.can_install())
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
            move |_| sender.input(ContentMsg::Upgrade(UpgradeMsg::All))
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

        let library = ContentLibrary::new(game_dir.join(spec.kind.dir()), spec.kind);
        let mut model = Self {
            config,
            shell,
            page_toast,
            root_path,
            name,
            spec,
            game_dir,
            access,
            source,
            providers,
            list,
            install_button: download,
            upgrade_all_button,
            refresh_indicator,
            library,
            detail: DetailSession::default(),
            files: FileActions::default(),
            upgrade: UpgradeFlow::default(),
            loader_generation: 0,
            loader_task: None,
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

        model.library.restart_watch(scan_emitter(&sender));

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentMsg::Download => {
                if !self.access.can_install() {
                    self.shell
                        .page_toast(&self.page_toast, self.install_blocked_text());
                    return;
                }
                let _ = sender.output(ContentOut::Download {
                    kind: self.spec.kind,
                });
            }
            ContentMsg::Shown => {
                self.library.set_visible(true);
                // 版本隔离可能在「启动」页改过，这里同步一次；目录变了才重扫。
                let (game_dir, isolated) = {
                    let config = self.config.read();
                    effective_game_dir(&config, &self.root_path, &self.name)
                };
                let dir_changed = game_dir != self.game_dir;
                if isolated != self.access.isolated || dir_changed {
                    self.access.isolated = isolated;
                    self.library.mark_stale();
                }
                if dir_changed {
                    self.game_dir = game_dir;
                    self.library
                        .set_content_dir(self.content_dir(), scan_emitter(&sender));
                }
                self.refresh_loader(&sender);
                // 上次扫描失败后，下次显示时再试一次。
                if self.library.error().is_some() {
                    self.library.mark_stale();
                }
            }
            ContentMsg::Hidden => self.library.set_visible(false),
            ContentMsg::OpenFolder => self.open_folder(),
            ContentMsg::Renamed(name) => {
                self.name = name;
                self.library.mark_stale();
                self.refresh_loader(&sender);
            }
            ContentMsg::ListOut(out) => match out {
                ContentListOut::Activated(index) => self.open_detail(index, &sender),
                ContentListOut::Action {
                    index,
                    action: ContentAction::ToggleDisabled,
                } => self.toggle_disabled(index, &sender),
                ContentListOut::NearEnd => {}
            },
            ContentMsg::Scan(message) => {
                if let Some(items) = self.library.handle(message) {
                    let _ = self.list.sender().send(ContentListMsg::SetItems(items));
                }
            }
            ContentMsg::Files(message) => {
                let emit = files_emitter(&sender);
                if let Some(outcome) = self.files.handle(message, emit) {
                    match outcome {
                        FilesOutcome::Toggled {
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
                            self.library.mark_stale();
                        }
                        FilesOutcome::Deleted {
                            path,
                            title,
                            result,
                        } => {
                            match result {
                                Ok(()) => {
                                    self.detail.close_path(&path);
                                    self.shell
                                        .page_toast(&self.page_toast, &format!("已删除 {title}"));
                                }
                                Err(err) => self
                                    .shell
                                    .page_toast(&self.page_toast, &format!("删除失败：{err}")),
                            }
                            self.library.mark_stale();
                        }
                    }
                }
            }
            ContentMsg::Upgrade(message) => self.handle_upgrade(message, &sender),
            ContentMsg::Detail(message) => {
                if let Some(outcome) = self.detail.handle(message) {
                    match outcome {
                        DetailOutcome::Upgrade {
                            path,
                            cached_update,
                        } => {
                            if self.library.row_by_path(&path).is_none() {
                                self.shell
                                    .page_toast(&self.page_toast, "内容已变化，请重新打开");
                            } else {
                                self.handle_upgrade(
                                    UpgradeMsg::Row {
                                        path,
                                        cached_update,
                                    },
                                    &sender,
                                );
                            }
                        }
                        DetailOutcome::Delete { path } => self.request_delete(path, &sender),
                    }
                }
            }
            ContentMsg::LoaderDetected {
                generation,
                has_loader,
            } => {
                if generation == self.loader_generation {
                    self.loader_task = None;
                    self.access.has_loader = Some(has_loader);
                }
            }
        }
        self.reload_if_idle(&sender);
        self.sync_upgrade_controls();
    }
}

impl ContentPage {
    fn loading(&self) -> bool {
        self.library.loading()
    }

    fn has_items(&self) -> bool {
        self.library.has_items()
    }

    fn content_dir(&self) -> PathBuf {
        self.game_dir.join(self.spec.kind.dir())
    }

    /// 重算游戏目录并扫描；目录变了就换监听目标。
    fn reload_if_idle(&mut self, sender: &ComponentSender<Self>) {
        if !self.library.wants_reload(self.upgrade_flow_active()) {
            return;
        }
        let (game_dir, isolated) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.root_path, &self.name)
        };
        self.access.isolated = isolated;
        if game_dir != self.game_dir {
            self.game_dir = game_dir;
            self.library
                .set_content_dir(self.content_dir(), scan_emitter(sender));
        }
        self.library
            .start_reload(Arc::clone(&self.providers), scan_emitter(sender));
    }

    fn upgrade_flow_active(&self) -> bool {
        self.files.is_busy() || self.upgrade.flow_active()
    }

    /// 模组页在显示或改名时重新检测加载器；资源包 / 光影包不依赖加载器。
    fn refresh_loader(&mut self, sender: &ComponentSender<Self>) {
        if self.spec.kind != ContentType::Mod {
            return;
        }
        self.loader_generation += 1;
        let generation = self.loader_generation;
        self.access.has_loader = None;
        let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
        let input = sender.input_sender().clone();
        let task = relm4::spawn(async move {
            let has_loader = detect_version(&reference).await.is_ok_and(|detected| {
                detected.loaders.iter().any(|loader| {
                    matches!(
                        loader.kind,
                        DetectedLoaderKind::Fabric
                            | DetectedLoaderKind::Forge
                            | DetectedLoaderKind::NeoForge
                    )
                })
            });
            let _ = input.send(ContentMsg::LoaderDetected {
                generation,
                has_loader,
            });
        });
        self.loader_task = Some(TaskGuard(task));
    }

    fn install_blocked_text(&self) -> &'static str {
        if !self.access.isolated {
            "版本隔离未开启，无法安装模组"
        } else if self.access.has_loader.is_none() {
            "正在检测模组加载器，请稍候"
        } else {
            "未安装模组加载器，无法安装模组"
        }
    }

    fn upgrade_blocked_text(&self) -> &'static str {
        if !self.access.isolated {
            "版本隔离未开启，无法检查更新"
        } else if self.spec.kind == ContentType::Mod && self.access.has_loader.is_none() {
            "正在检测模组加载器，请稍候"
        } else {
            "未安装模组加载器，无法检查更新"
        }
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
        if self.library.error().is_some() {
            "dialog-warning-symbolic"
        } else {
            content_icon_name(self.spec.kind)
        }
    }

    fn empty_title(&self) -> &'static str {
        if self.library.error().is_some() {
            "无法读取内容目录"
        } else {
            self.spec.empty_title
        }
    }

    fn empty_description(&self) -> Option<&str> {
        self.library.error()
    }

    fn open_detail(&mut self, index: usize, sender: &ComponentSender<Self>) {
        if self.detail.is_open() {
            return;
        }
        let Some(row) = self.library.row(index).cloned() else {
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let upgrade_enabled =
            self.upgrade
                .row_enabled(&row, self.access.can_upgrade(), self.global_blocked());
        let delete_enabled = self.file_operation_enabled();
        let request = DetailOpen {
            window,
            path: row.path,
            title: row.title,
            version: row.version,
            description: row.description,
            disabled: row.disabled,
            icon: row.icon,
            icon_url: row.icon_url,
            icon_name: content_icon_name(self.spec.kind),
            links: row.links,
            upgrade_enabled,
            delete_enabled,
            kind: self.spec.kind,
            reference: VersionRef::new(self.root_path.clone(), self.name.clone()),
            source: self.source.clone(),
            icons: icon_cache(),
            providers: Arc::clone(&self.providers),
            identified: row.identified.first().cloned(),
            can_upgrade: self.access.can_upgrade(),
        };
        self.detail.open(request, detail_emitter(sender));
    }

    fn handle_upgrade(&mut self, message: UpgradeMsg, sender: &ComponentSender<Self>) {
        let context = self.upgrade_context();
        let emit = upgrade_emitter(sender);
        let rescan = self
            .upgrade
            .handle(message, self.library.rows(), &context, &emit);
        if rescan {
            self.library.mark_stale();
        }
    }

    fn upgrade_context(&self) -> UpgradeContext {
        UpgradeContext {
            kind: self.spec.kind,
            root_path: self.root_path.clone(),
            name: self.name.clone(),
            game_dir: self.game_dir.clone(),
            source: self.source.clone(),
            providers: Arc::clone(&self.providers),
            config: self.config.clone(),
            shell: Rc::clone(&self.shell),
            page_toast: self.page_toast.clone(),
            can_upgrade: self.access.can_upgrade(),
            upgrade_blocked_text: self.upgrade_blocked_text(),
            loading: self.library.loading(),
            file_blocked_text: self.files.busy_text(),
        }
    }

    fn request_delete(&mut self, path: PathBuf, sender: &ComponentSender<Self>) {
        if self.library.loading() || self.upgrade_flow_active() {
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        let Some(row) = self.library.row_by_path(&path).cloned() else {
            self.shell
                .page_toast(&self.page_toast, "内容已变化，请重新打开");
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let emit = files_emitter(sender);
        if !self
            .files
            .request_delete(row.path, row.title, &window, emit)
        {
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
        }
    }

    fn toggle_disabled(&mut self, index: usize, sender: &ComponentSender<Self>) {
        let Some(row) = self.library.row(index).cloned() else {
            return;
        };
        if self.library.loading() || self.upgrade_flow_active() {
            self.revert_toggle(index, row.disabled);
            let text = self.operation_blocked_text();
            self.shell.page_toast(&self.page_toast, text);
            return;
        }
        let emit = files_emitter(sender);
        if let Err(err) = self.files.toggle(row.path, row.title, row.disabled, emit) {
            self.revert_toggle(index, row.disabled);
            self.shell.page_toast(&self.page_toast, &err);
        }
    }

    fn revert_toggle(&self, index: usize, disabled: bool) {
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetDisabled { index, disabled });
    }

    fn operation_blocked_text(&self) -> &'static str {
        if self.library.loading() {
            "正在读取内容，请稍候"
        } else if self.upgrade.is_running() {
            "正在升级，请稍候"
        } else if let Some(text) = self.files.busy_text() {
            text
        } else if self.upgrade.has_checks() {
            "正在检查更新，请稍候"
        } else {
            "正在处理升级确认，请稍候"
        }
    }

    fn sync_upgrade_controls(&self) {
        self.refresh_indicator
            .set_visible(self.library.loading() && self.library.has_items());
        self.install_button
            .set_tooltip_text(Some(if self.access.can_install() {
                content_install_label(self.spec.kind)
            } else {
                self.install_blocked_text()
            }));
        self.install_button.set_sensitive(self.access.can_install());
        self.upgrade_all_button
            .set_tooltip_text(Some(if self.access.can_upgrade() {
                "检查所有内容的更新"
            } else {
                self.upgrade_blocked_text()
            }));
        let global_blocked = self.global_blocked();
        self.upgrade_all_button.set_sensitive(
            self.access.can_upgrade() && !global_blocked && !self.upgrade.has_checks(),
        );
        let row_enabled: Vec<bool> = self
            .library
            .rows()
            .iter()
            .map(|row| {
                self.upgrade
                    .row_enabled(row, self.access.can_upgrade(), global_blocked)
            })
            .collect();
        let file_operation_enabled = self.file_operation_enabled();
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetToggleEnabled(file_operation_enabled));
        let enabled = self
            .detail
            .path()
            .and_then(|path| self.library.row_index_by_path(path))
            .and_then(|index| row_enabled.get(index).copied())
            .unwrap_or(false);
        self.detail.sync_upgrade_enabled(enabled);
        self.detail.sync_delete_enabled(file_operation_enabled);
    }

    fn file_operation_enabled(&self) -> bool {
        !self.global_blocked() && !self.upgrade.has_checks()
    }

    fn global_blocked(&self) -> bool {
        self.library.loading()
            || self.files.is_busy()
            || self.upgrade.is_running()
            || self.upgrade.has_dialog_or_pending()
    }
}

fn scan_emitter(sender: &ComponentSender<ContentPage>) -> Emit<ScanMsg> {
    let input = sender.input_sender().clone();
    Arc::new(move |message| {
        let _ = input.send(ContentMsg::Scan(message));
    })
}

fn files_emitter(sender: &ComponentSender<ContentPage>) -> Emit<FilesMsg> {
    let input = sender.input_sender().clone();
    Arc::new(move |message| {
        let _ = input.send(ContentMsg::Files(message));
    })
}

fn detail_emitter(sender: &ComponentSender<ContentPage>) -> Emit<DetailMsg> {
    let input = sender.input_sender().clone();
    Arc::new(move |message| {
        let _ = input.send(ContentMsg::Detail(message));
    })
}

fn upgrade_emitter(sender: &ComponentSender<ContentPage>) -> Emit<UpgradeMsg> {
    let input = sender.input_sender().clone();
    Arc::new(move |message| {
        let _ = input.send(ContentMsg::Upgrade(message));
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    fn access(kind: ContentType, isolated: bool, has_loader: Option<bool>) -> ContentAccess {
        ContentAccess {
            kind,
            isolated,
            has_loader,
        }
    }

    #[test]
    fn mod_install_and_upgrade_require_isolation_and_loader() {
        let ready = access(ContentType::Mod, true, Some(true));
        assert!(ready.can_install());
        assert!(ready.can_upgrade());

        let no_loader = access(ContentType::Mod, true, Some(false));
        assert!(!no_loader.can_install());
        assert!(!no_loader.can_upgrade());

        let checking = access(ContentType::Mod, true, None);
        assert!(!checking.can_install());
        assert!(!checking.can_upgrade());
    }

    #[test]
    fn mod_without_isolation_cannot_install_even_with_loader() {
        let not_isolated = access(ContentType::Mod, false, Some(true));
        assert!(!not_isolated.can_install());
        assert!(!not_isolated.can_upgrade());
    }

    #[test]
    fn packs_keep_install_without_isolation_but_cannot_upgrade() {
        for kind in [ContentType::ResourcePack, ContentType::ShaderPack] {
            let not_isolated = access(kind, false, Some(true));
            assert!(not_isolated.can_install());
            assert!(!not_isolated.can_upgrade());

            let isolated = access(kind, true, Some(true));
            assert!(isolated.can_install());
            assert!(isolated.can_upgrade());
        }
    }

    #[test]
    fn packs_do_not_depend_on_mod_loader() {
        for kind in [ContentType::ResourcePack, ContentType::ShaderPack] {
            let no_loader = access(kind, true, Some(false));
            assert!(no_loader.can_install());
            assert!(no_loader.can_upgrade());
        }
    }
}
