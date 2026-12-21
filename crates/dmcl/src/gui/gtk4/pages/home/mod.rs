//! 主页：一个 Minecraft 根目录下的已安装实例。
//!
//! 每个主页固定绑定一个根目录，并从程序启动起常驻。关闭标签只影响显示，
//! 不会结束游戏进程，也不会丢失运行状态；运行状态由本页持有的 [`dmcl_launch::GameMonitor`] 监视。
//!
//! 版本目录由 `dmcl-watch` 监听，相关变更静默后再重新读取列表，不做固定轮询。

mod category_section;
mod crash_report;
mod create_instance;
mod instance_card;
mod instance_warning;
mod java;
pub(crate) mod message;

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use dmcl_watch::{Event, EventKind, WatchSpec, WatchTarget, Watcher};
use relm4::adw;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use dmcl_account::{DeviceCodeLogin, RefreshTokenStore};
use dmcl_game::{VersionRef, detect_version};
use dmcl_launch::GameSession;
use dmcl_mcmeta::layout::{installed_versions, version_dir};
use dmcl_task::CancelHandle;

use crate::config::{AccountConfig, KeyringTokenStore, LaunchConfig, read_instance_category};
use crate::gui::gtk4::app::page_host::TabTitle;
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::widgets::account_login::{LoginMsg, LoginPurpose, MicrosoftLogin};
use crate::gui::gtk4::widgets::instance_icon::{IconKind, InstanceIcon};

use category_section::{CategorySection, group_instances};
use instance_card::CardOut;
pub(crate) use message::{HomeMsg, InstanceEntry};

/// 主页的全局样式：底部胶囊操作栏、选中磁贴的高亮、右下角新建按钮。
pub(crate) const CSS: &str = "\
.dmcl-action-bar { border-radius: 9999px; padding: 4px; box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.18); }
.dmcl-instance-selected { background: color-mix(in srgb, currentColor 12%, transparent); border-radius: 12px; }
.dmcl-add-instance { min-width: 48px; min-height: 48px; border-radius: 9999px; box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.24); }";

/// 主页发给 App 的动作。App 用创建主页时捕获的 root 处理，不需要跟踪当前选中的主页。
#[derive(Debug)]
pub(crate) enum HomeOut {
    /// 打开「新建实例」页；`categories` 是当前主页已有分类的拷贝，用于输入建议。
    CreateCustom { categories: Vec<String> },
    /// 打开某个实例的设置页；`categories` 是当前主页已有分类的拷贝，用于分类输入建议。
    Manage {
        name: String,
        categories: Vec<String>,
    },
}

/// 实例的运行状态。界面文案、按钮动作、磁贴绿点都从它派生。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InstanceState {
    /// 没在启动，也没在运行。
    Idle,
    /// 启动链还在跑，游戏进程尚未起来。
    Starting,
    /// 游戏进程已经起来。
    Running,
    /// 已经请求停止/取消，正在等启动链或游戏进程收尾。
    Stopping,
}

/// 主页里的活动实例。Idle 不进入 map。
struct InstanceRuntime {
    state: InstanceState,
    source: RuntimeSource,
}

enum RuntimeSource {
    /// 正在读取实例配置，或本页启动链还在跑；`cancel` 为空表示还在读取配置。
    Starting {
        cancel: Option<CancelHandle>,
        token: u64,
    },
    /// 本页拿到的 GameSession 正在监视。
    Monitor {
        /// 先于 stop 声明：drop 时先 abort monitor task，再丢掉 stop sender，
        /// 避免 oneshot 变成 Err 后误触发停止分支。
        _task: TaskGuard,
        stop: Option<tokio::sync::oneshot::Sender<()>>,
    },
}

/// 等待重新登录后自动重试的一次启动。
struct PendingRelogin {
    name: String,
    launch: LaunchConfig,
}

/// 组件里的后台任务；drop 时主动中止。
struct TaskGuard(relm4::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub(crate) struct HomePage {
    shell: Rc<Shell>,
    /// 共享配置的只读句柄；启动 / 安装时现读，始终是最新值。
    config: ConfigRef,
    root_path: PathBuf,
    /// 主窗口：实例配置警告框以它为父窗口。
    window: adw::ApplicationWindow,
    /// 页面级提示：只有主页可见时才显示。
    page_toast: PageToast,
    /// 按分类分组的实例磁贴。
    sections: FactoryVecDeque<CategorySection>,
    /// 当前选中的版本名。重建卡片时按名字恢复。
    selected: Option<String>,
    /// 正在读取实例列表。列表为空时用它显示载入动画，避免先闪一下空状态。
    loading: bool,
    /// `versions/` 目录里的版本，保持 `installed_versions` 的顺序。
    installed: Vec<String>,
    /// 已读取的实例分类；活动但暂时不在目录里的实例保留原分类。
    categories: HashMap<String, Option<String>>,
    /// 已安装实例的图标。活动但不在目录里的幽灵卡片没有图标，保留首字母头像。
    icons: HashMap<String, InstanceIcon>,
    /// 当前活动实例，key 是版本名。
    runtimes: HashMap<String, InstanceRuntime>,
    /// 每次点击启动分配的编号，用来丢弃已经取消或过期的异步读取结果。
    next_launch_token: u64,
    /// 启动触发的微软重新登录窗口与待重试的启动。
    login: MicrosoftLogin,
    pending_relogin: Option<PendingRelogin>,
    watch_task: Option<TaskGuard>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for HomePage {
    type Init = (Rc<Shell>, PathBuf, adw::ApplicationWindow, TabTitle);
    type Input = HomeMsg;
    type Output = HomeOut;

    view! {
        gtk::Overlay {
            #[wrap(Some)]
            set_child = &gtk::Stack {
                add_named[Some("grid")] = &gtk::ScrolledWindow {
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_vexpand: true,
                    // 点空白处取消选中（点磁贴时按钮会 claim 掉点击，不会冒泡到这里）。
                    add_controller = gtk::GestureClick {
                        connect_pressed[sender] => move |_, _, _, _| sender.input(HomeMsg::Deselect),
                    },

                    #[local_ref]
                    sections_widget -> gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        // 组内标题与卡片间距是 12，这里再留出明显更大的组间距，避免上一组卡片和下一组标题挤在一起。
                        set_spacing: 64,
                        set_margin_top: 18,
                        set_margin_bottom: 80,
                        set_margin_start: 18,
                        set_margin_end: 18,
                    },
                },

                add_named[Some("empty")] = &adw::StatusPage {
                    set_icon_name: Some("view-grid-symbolic"),
                    set_title: "还没有安装任何版本",
                    set_description: Some("点击右下角按钮添加新的 Minecraft 实例"),
                },

                // 列表为空且正在扫描版本目录时显示，避免空状态抢占首屏。
                add_named[Some("loading")] = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_height_request: 48,

                    adw::Spinner {
                        set_valign: gtk::Align::Center,
                    },

                    gtk::Label {
                        add_css_class: "dim-label",
                        set_label: "载入实例列表…",
                    },
                },

                // 放在 add_named 之后：初始化时三个页面已经存在。
                #[watch]
                set_visible_child_name: if model.loading && model.sections.is_empty() {
                    "loading"
                } else if model.sections.is_empty() {
                    "empty"
                } else {
                    "grid"
                },
            },

            // 底部胶囊操作栏：浮在网格上，只在选中实例时出现。
            add_overlay = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 4,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::End,
                set_margin_bottom: 18,
                add_css_class: "card",
                add_css_class: "dmcl-action-bar",
                #[watch]
                set_visible: model.selected.is_some(),

                gtk::Label {
                    add_css_class: "heading",
                    set_margin_start: 10,
                    set_margin_end: 4,
                    #[watch]
                    set_label: model.selected_name(),
                },

                gtk::Button {
                    add_css_class: "flat",
                    #[watch]
                    set_sensitive: model.action_enabled(),
                    connect_clicked => HomeMsg::Toggle,
                    #[wrap(Some)]
                    set_child = &adw::ButtonContent {
                        #[watch]
                        set_label: model.action_text(),
                        #[watch]
                        set_icon_name: model.action_icon(),
                    },
                },

                gtk::Button {
                    add_css_class: "flat",
                    connect_clicked => HomeMsg::Manage,
                    #[wrap(Some)]
                    set_child = &adw::ButtonContent {
                        set_icon_name: "document-properties-symbolic",
                        set_label: "管理",
                    },
                },

                gtk::Button {
                    set_icon_name: "window-close-symbolic",
                    add_css_class: "flat",
                    connect_clicked => HomeMsg::Deselect,
                },
            },

            // 右下角悬浮的新建实例按钮。它属于这个主页，所以目标 root 是确定的。
            add_overlay = &gtk::Button {
                set_icon_name: "list-add-symbolic",
                set_tooltip_text: Some("新建实例"),
                set_halign: gtk::Align::End,
                set_valign: gtk::Align::End,
                set_margin_end: 24,
                set_margin_bottom: 24,
                add_css_class: "circular",
                add_css_class: "suggested-action",
                add_css_class: "dmcl-add-instance",
                connect_clicked => HomeMsg::CreateInstance,
            },
        }
    }

    fn init(
        (shell, root_path, window, tab): Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        tab.set_icon_name("go-home-symbolic");
        let config = config_store::store().config();
        let sections = FactoryVecDeque::builder()
            .launch(gtk::Box::new(gtk::Orientation::Vertical, 24))
            .forward(sender.input_sender(), |msg| match msg {
                CardOut::Select(name) => HomeMsg::Select(name),
                CardOut::Launch(name) => HomeMsg::Launch(name),
            });
        let mut model = HomePage {
            shell,
            config,
            root_path,
            window,
            page_toast: PageToast::new(&root_widget),
            sections,
            selected: None,
            // 初始化后立刻 Reload；先置 true，避免首帧闪一下空状态。
            loading: true,
            installed: Vec::new(),
            categories: HashMap::new(),
            icons: HashMap::new(),
            runtimes: HashMap::new(),
            next_launch_token: 0,
            login: MicrosoftLogin::new(),
            pending_relogin: None,
            watch_task: None,
        };

        let sections_widget = model.sections.widget();
        let widgets = view_output!();

        // 安装 / 删除版本后自动刷新：watch 版本目录，变化后再重新扫描。
        model.watch_task = Some(TaskGuard(relm4::spawn(watch_versions(
            model.root_path.clone(),
            sender.clone(),
        ))));
        sender.input(HomeMsg::Reload);
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            HomeMsg::Reload => {
                self.loading = true;
                let root = self.root_path.clone();
                let sender = sender.clone();
                relm4::spawn(async move {
                    let result = load_instances(&root)
                        .await
                        .map_err(|err| format!("{err:#}"));
                    sender.input(HomeMsg::Loaded(result));
                });
            }
            HomeMsg::Loaded(Ok(instances)) => {
                self.loading = false;
                self.installed = instances
                    .iter()
                    .map(|instance| instance.name.clone())
                    .collect();
                self.icons.clear();
                for instance in instances {
                    self.icons.insert(instance.name.clone(), instance.icon);
                    self.categories.insert(instance.name, instance.category);
                }
                self.sync_sections();
            }
            HomeMsg::Loaded(Err(err)) => {
                self.loading = false;
                self.shell
                    .page_toast(&self.page_toast, &format!("读取已安装版本失败：{err}"));
            }

            HomeMsg::Select(name) => self.select(name),
            HomeMsg::Deselect => self.deselect(),
            HomeMsg::Launch(name) => match self.state_of(&name) {
                InstanceState::Idle => self.request_start(name, &sender),
                InstanceState::Starting => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("{name} 正在启动"));
                }
                InstanceState::Running => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("{name} 已在运行"));
                }
                InstanceState::Stopping => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("{name} 正在停止"));
                }
            },
            HomeMsg::Toggle => {
                let Some(name) = self.selected.clone() else {
                    return;
                };
                match self.state_of(&name) {
                    InstanceState::Idle => self.request_start(name, &sender),
                    InstanceState::Starting | InstanceState::Running => self.stop(&name),
                    InstanceState::Stopping => {}
                }
            }
            HomeMsg::InstanceConfigLoaded {
                name,
                token,
                loaded,
            } => {
                if !self.is_pending_launch(&name, token) {
                    return;
                }
                if let Some(error) = loaded.error {
                    let launch = loaded.launch;
                    let continue_name = name.clone();
                    let continue_sender = sender.clone();
                    let cancel_name = name;
                    let cancel_sender = sender.clone();
                    instance_warning::show(
                        &self.window,
                        &error,
                        move || {
                            continue_sender.input(HomeMsg::LaunchConfirmed {
                                name: continue_name.clone(),
                                token,
                                launch: launch.clone(),
                            });
                        },
                        move || {
                            cancel_sender.input(HomeMsg::LaunchCancelled {
                                name: cancel_name.clone(),
                                token,
                            });
                        },
                    );
                } else {
                    self.begin_start(name, token, loaded.launch, &sender);
                }
            }
            HomeMsg::LaunchConfirmed {
                name,
                token,
                launch,
            } => {
                if self.is_pending_launch(&name, token) {
                    self.begin_start(name, token, launch, &sender);
                }
            }
            HomeMsg::LaunchCancelled { name, token } => {
                if self.is_pending_launch(&name, token) {
                    self.runtimes.remove(&name);
                    self.sync_sections();
                }
            }
            HomeMsg::Launched { name, session } => {
                self.on_launched(name, session, &sender);
            }
            HomeMsg::LaunchFailed { name } => {
                if self
                    .runtimes
                    .get(&name)
                    .is_some_and(|runtime| matches!(runtime.source, RuntimeSource::Starting { .. }))
                {
                    self.runtimes.remove(&name);
                    self.sync_sections();
                }
            }
            HomeMsg::LaunchLoginRequired { name, launch } => {
                self.handle_launch_login_required(name, launch, &sender)
            }
            HomeMsg::Login(message) => self.handle_login(message, &sender),
            HomeMsg::ReloginCredentialSaved {
                key,
                username,
                uuid,
                error,
            } => self.finish_relogin(key, username, uuid, error, &sender),
            HomeMsg::MonitorExited {
                name,
                stopped,
                status,
                launch,
                log_path,
            } => {
                let accept = self.runtimes.get(&name).is_some_and(|runtime| {
                    matches!(runtime.source, RuntimeSource::Monitor { .. })
                        && matches!(
                            runtime.state,
                            InstanceState::Running | InstanceState::Stopping
                        )
                });
                if !accept {
                    return;
                }
                self.runtimes.remove(&name);
                self.sync_sections();
                if stopped {
                    self.shell.global_toast(&format!("{name} 已停止"));
                } else if matches!(&status, Ok(status) if status.success()) {
                    self.shell.global_toast(&format!("{name} 已退出"));
                } else {
                    let report = crash_report::CrashReport {
                        instance: name,
                        exit: dmcl_crash_analysis::Exit::from_status(&status),
                        launch,
                        log_path,
                    };
                    let sender = sender.clone();
                    crash_report::show(&self.window, &report, move |result| {
                        let _ = sender.input_sender().send(HomeMsg::ExportFinished(result));
                    });
                }
            }
            HomeMsg::ExportFinished(result) => match result {
                Ok(path) => self
                    .shell
                    .global_toast(&format!("已导出崩溃日志：{}", path.display())),
                Err(err) => self.shell.global_toast(&format!("导出崩溃日志失败：{err}")),
            },
            HomeMsg::WatchFailed(err) => {
                self.shell.global_toast(&format!("监听版本目录失败：{err}"));
            }
            HomeMsg::Manage => {
                if let Some(name) = self.selected.clone() {
                    let categories = self.category_names();
                    let _ = sender.output(HomeOut::Manage { name, categories });
                }
            }
            HomeMsg::CreateInstance => {
                create_instance::show(&self.window, &sender, self.category_names())
            }
            // 句柄指向的就是共享配置本身，不需要保存新值；消息只用来触发一次重画。
            HomeMsg::ConfigChanged => {}
        }
    }
}

impl HomePage {
    /// 拼出本 root 的启动链。
    fn launch_chain(
        &self,
        name: &str,
        launch: &LaunchConfig,
    ) -> anyhow::Result<dmcl_task::TaskGraph<GameSession>> {
        let version = dmcl_game::VersionRef::new(self.root_path.clone(), name);
        let java = Arc::new(java::GuiJavaResolver {
            choice: launch.java.clone(),
            config: self.config.clone(),
        });
        let config = self.config.read();
        let hook = Arc::new(java::GuiJavaInstalledHook::new(self.config.clone()));
        let (chain, game, game_dir, mut process) =
            config.launch_options(launch, version, java, Some(hook))?;
        // GUI 捕获本次会话的输出，异常退出时用它显示完整日志并导出。
        process.log_path = Some(dmcl_launch::session_log_path(name));
        let files = Arc::new(config.game_files_options(config.download_source()));
        let jre = config.launch_jre_auto_install(launch);
        Ok(dmcl_launch::launch_chain(
            chain, game, game_dir, process, files, jre,
        ))
    }

    /// 异步读取实例配置；有警告先弹确认框，否则直接开始。
    ///
    /// 读取完成前就占住该实例的 `Starting` 状态，避免重复点击并发启动。
    fn request_start(&mut self, name: String, sender: &ComponentSender<Self>) {
        let token = self.next_launch_token;
        self.next_launch_token = self.next_launch_token.wrapping_add(1);
        self.runtimes.insert(
            name.clone(),
            InstanceRuntime {
                state: InstanceState::Starting,
                source: RuntimeSource::Starting {
                    cancel: None,
                    token,
                },
            },
        );
        self.sync_sections();
        let config = self.config.read().clone();
        let root = self.root_path.clone();
        let sender = sender.clone();
        relm4::spawn_local(async move {
            let loaded = config.load_instance(&root, &name).await;
            sender.input(HomeMsg::InstanceConfigLoaded {
                name,
                token,
                loaded,
            });
        });
    }

    fn is_pending_launch(&self, name: &str, token: u64) -> bool {
        self.runtimes.get(name).is_some_and(|runtime| {
            runtime.state == InstanceState::Starting
                && matches!(
                    runtime.source,
                    RuntimeSource::Starting {
                        cancel: None,
                        token: current
                    } if current == token
                )
        })
    }

    fn begin_start(
        &mut self,
        name: String,
        token: u64,
        launch: LaunchConfig,
        sender: &ComponentSender<Self>,
    ) {
        let chain = match self.launch_chain(&name, &launch) {
            Ok(chain) => chain,
            Err(err) => {
                self.runtimes.remove(&name);
                self.sync_sections();
                self.shell
                    .global_toast(&format!("启动 {name} 失败：{err:#}"));
                return;
            }
        };
        let cancel = chain.cancel_handle();
        self.runtimes.insert(
            name.clone(),
            InstanceRuntime {
                state: InstanceState::Starting,
                source: RuntimeSource::Starting {
                    cancel: Some(cancel),
                    token,
                },
            },
        );
        self.sync_sections();

        let handle = self.shell.run(format!("启动 {name}"), chain);
        // 启动链已经在任务对话框里跑，主动打开让用户看到进度。
        self.shell.open_tasks();
        let sender = sender.clone();
        let task_name = name;
        let retry_launch = launch;
        // 这个任务不挂在 HomePage 的 TaskGuard 上：关闭标签后启动链继续跑，结果仍会
        // 回到常驻的组件。只有程序退出时发送失败，GameSession 随消息一起丢弃，
        // 游戏进程继续独立运行。
        relm4::spawn(async move {
            match handle.finished_detailed().await {
                Ok(session) => match std::sync::Arc::try_unwrap(session) {
                    Ok(session) => {
                        let _ = sender.input_sender().send(HomeMsg::Launched {
                            name: task_name,
                            session,
                        });
                    }
                    Err(_) => {
                        let _ = sender
                            .input_sender()
                            .send(HomeMsg::LaunchFailed { name: task_name });
                    }
                },
                Err(error) if error.requires_login => {
                    let _ = sender.input_sender().send(HomeMsg::LaunchLoginRequired {
                        name: task_name,
                        launch: retry_launch,
                    });
                }
                Err(_) => {
                    let _ = sender
                        .input_sender()
                        .send(HomeMsg::LaunchFailed { name: task_name });
                }
            }
        });
    }

    fn on_launched(&mut self, name: String, session: GameSession, sender: &ComponentSender<Self>) {
        let Some(runtime) = self.runtimes.get_mut(&name) else {
            return;
        };
        if !matches!(runtime.source, RuntimeSource::Starting { .. }) {
            return;
        }
        let was_stopping = runtime.state == InstanceState::Stopping;
        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        let stop = if was_stopping {
            let _ = stop_tx.send(());
            None
        } else {
            runtime.state = InstanceState::Running;
            Some(stop_tx)
        };
        runtime.source = RuntimeSource::Monitor {
            _task: TaskGuard(spawn_monitor(
                session,
                stop_rx,
                name.clone(),
                sender.clone(),
            )),
            stop,
        };
        self.sync_sections();
    }

    fn stop(&mut self, name: &str) {
        let Some(runtime) = self.runtimes.get_mut(name) else {
            return;
        };
        let mut cancel_pending = false;
        match &mut runtime.source {
            RuntimeSource::Starting { cancel, .. } => {
                if let Some(cancel) = cancel.take() {
                    cancel.cancel();
                    runtime.state = InstanceState::Stopping;
                } else {
                    // 还在读实例配置：直接撤销占位，异步结果回来时按 token 丢弃。
                    cancel_pending = true;
                }
            }
            RuntimeSource::Monitor { stop, .. } => {
                if let Some(stop) = stop.take() {
                    let _ = stop.send(());
                }
                runtime.state = InstanceState::Stopping;
            }
        }
        if cancel_pending {
            self.runtimes.remove(name);
        }
        self.sync_sections();
    }

    /// 从 installed + runtimes + categories 重建分组并恢复选中项。
    fn sync_sections(&mut self) {
        let active: Vec<String> = self.runtimes.keys().cloned().collect();
        let names = visible_versions(&self.installed, active);

        if self
            .selected
            .as_ref()
            .is_some_and(|selected| !names.contains(selected))
        {
            self.selected = None;
        }

        let entries: Vec<(String, Option<String>)> = names
            .into_iter()
            .map(|name| {
                let category = self.categories.get(&name).cloned().flatten();
                (name, category)
            })
            .collect();
        let groups = group_instances(entries);

        let selected = self.selected.clone();
        let runtimes = &self.runtimes;
        let icons = &self.icons;
        let mut guard = self.sections.guard();
        guard.clear();
        for (title, names) in groups {
            let cards = names
                .into_iter()
                .map(|name| {
                    let state = runtimes
                        .get(&name)
                        .map(|runtime| runtime.state)
                        .unwrap_or(InstanceState::Idle);
                    let is_selected = selected.as_deref() == Some(name.as_str());
                    let icon = icons.get(&name).cloned();
                    (name, state, is_selected, icon)
                })
                .collect();
            guard.push_back((title, cards));
        }
    }

    fn apply_selection(&mut self) {
        let selected = self.selected.clone();
        let mut sections = self.sections.guard();
        for section in sections.iter_mut() {
            let mut cards = section.cards.guard();
            for card in cards.iter_mut() {
                card.selected = selected.as_deref() == Some(card.name.as_str());
            }
        }
    }

    /// 当前已安装实例用到的分类，去重排序后给新建实例页做输入建议。
    fn category_names(&self) -> Vec<String> {
        let mut categories: Vec<String> = self
            .installed
            .iter()
            .filter_map(|name| self.categories.get(name).cloned().flatten())
            .collect();
        categories.sort();
        categories.dedup();
        categories
    }

    /// 操作栏上的实例名；没有选中时为空串（操作栏此时隐藏）。
    fn selected_name(&self) -> &str {
        self.selected.as_deref().unwrap_or_default()
    }

    fn action_state(&self) -> Option<InstanceState> {
        self.selected.as_deref().map(|name| self.state_of(name))
    }

    fn action_text(&self) -> &'static str {
        match self.action_state() {
            Some(InstanceState::Starting) => "取消",
            Some(InstanceState::Running) => "停止",
            Some(InstanceState::Stopping) => "停止中…",
            _ => "启动",
        }
    }

    fn action_icon(&self) -> &'static str {
        match self.action_state() {
            Some(InstanceState::Starting) => "process-stop-symbolic",
            Some(InstanceState::Running) => "media-playback-stop-symbolic",
            Some(InstanceState::Stopping) => "content-loading-symbolic",
            _ => "media-playback-start-symbolic",
        }
    }

    fn action_enabled(&self) -> bool {
        !matches!(self.action_state(), Some(InstanceState::Stopping))
    }

    fn state_of(&self, name: &str) -> InstanceState {
        self.runtimes
            .get(name)
            .map(|runtime| runtime.state)
            .unwrap_or(InstanceState::Idle)
    }

    fn select(&mut self, name: String) {
        self.selected = Some(name);
        self.apply_selection();
    }

    fn deselect(&mut self) {
        self.selected = None;
        self.apply_selection();
    }

    /// 启动链因账户未登录 / 凭据失效中止：清理启动状态，直接弹重新登录窗口并记住这次启动。
    fn handle_launch_login_required(
        &mut self,
        name: String,
        launch: LaunchConfig,
        sender: &ComponentSender<Self>,
    ) {
        if self
            .runtimes
            .get(&name)
            .is_some_and(|runtime| matches!(runtime.source, RuntimeSource::Starting { .. }))
        {
            self.runtimes.remove(&name);
            self.sync_sections();
        }
        let Some(key) = launch.account.clone() else {
            return;
        };
        let is_microsoft = matches!(
            self.config.read().accounts.get(&key),
            Some(AccountConfig::Microsoft { .. })
        );
        if !is_microsoft {
            return;
        }
        if self.login.is_active() {
            self.shell
                .global_toast("请先完成或关闭当前的登录窗口，再重试启动");
            return;
        }
        self.pending_relogin = Some(PendingRelogin { name, launch });
        self.login.start(
            &self.shell,
            LoginPurpose::Relogin(key),
            sender.input_sender().clone(),
            HomeMsg::Login,
        );
    }

    fn handle_login(&mut self, message: LoginMsg, sender: &ComponentSender<Self>) {
        match message {
            LoginMsg::Prompt { generation, prompt } => self.login.prompt(generation, &prompt),
            LoginMsg::Done { generation, result } => {
                let Some((purpose, result)) = self.login.finish(generation, result) else {
                    return;
                };
                let LoginPurpose::Relogin(key) = purpose else {
                    return;
                };
                match result {
                    Ok(login) => self.save_relogin(key, login, sender),
                    Err(err) => {
                        self.pending_relogin = None;
                        self.shell.global_toast(&format!("重新登录失败：{err}"));
                    }
                }
            }
            LoginMsg::Closed { generation } => {
                if self.login.closed(generation) {
                    self.pending_relogin = None;
                }
            }
        }
    }

    fn save_relogin(
        &mut self,
        key: String,
        login: DeviceCodeLogin,
        sender: &ComponentSender<Self>,
    ) {
        let username = login.account.username.clone();
        let uuid = login.account.uuid.clone();
        let credential = login.credential;
        let sender = sender.clone();
        relm4::spawn(async move {
            let error = KeyringTokenStore::new(&key)
                .save(&credential)
                .await
                .err()
                .map(|err| format!("{err:#}"));
            let _ = sender.input_sender().send(HomeMsg::ReloginCredentialSaved {
                key,
                username,
                uuid,
                error,
            });
        });
    }

    fn finish_relogin(
        &mut self,
        key: String,
        username: String,
        uuid: String,
        error: Option<String>,
        sender: &ComponentSender<Self>,
    ) {
        if let Some(error) = error {
            self.pending_relogin = None;
            self.shell
                .global_toast(&format!("保存 Microsoft 登录凭据失败：{error}"));
            return;
        }

        let mut update_error = None;
        let shell = self.shell.clone();
        config_store::store().update(
            |config| {
                let Some(AccountConfig::Microsoft {
                    username: saved_name,
                    uuid: saved_uuid,
                }) = config.accounts.get_mut(&key)
                else {
                    update_error = Some(format!("账户「{key}」已不存在"));
                    return;
                };
                *saved_name = username;
                *saved_uuid = uuid;
            },
            move |err| shell.global_toast(&format!("保存配置失败：{err:#}")),
        );
        if let Some(error) = update_error {
            self.pending_relogin = None;
            self.shell.global_toast(&format!("无法更新账户：{error}"));
            return;
        }

        let Some(pending) = self.pending_relogin.take() else {
            return;
        };
        // 登录窗口关闭到凭据落盘之间用户已经手动启动了同一实例：不再重复启动。
        if self.runtimes.contains_key(&pending.name) {
            self.shell.global_toast("账户已重新登录");
            return;
        }
        self.shell
            .global_toast(&format!("已重新登录，正在重新启动「{}」", pending.name));
        let token = self.next_launch_token;
        self.next_launch_token = self.next_launch_token.wrapping_add(1);
        self.runtimes.insert(
            pending.name.clone(),
            InstanceRuntime {
                state: InstanceState::Starting,
                source: RuntimeSource::Starting {
                    cancel: None,
                    token,
                },
            },
        );
        self.sync_sections();
        self.begin_start(pending.name, token, pending.launch, sender);
    }
}

/// 读取已安装版本及各自的分类；分类读取失败按未分类处理，不影响列表。
async fn load_instances(root: &Path) -> anyhow::Result<Vec<InstanceEntry>> {
    let mut entries = Vec::new();
    for version in installed_versions(root).await? {
        let category = read_instance_category(root, &version.name).await;
        let icon = load_instance_icon(root, &version.name).await;
        entries.push(InstanceEntry {
            name: version.name,
            category,
            icon,
        });
    }
    Ok(entries)
}

/// 自定义 `logo.png` 优先；没有时按版本 JSON 与加载器自动选择。
async fn load_instance_icon(root: &Path, name: &str) -> InstanceIcon {
    let logo = version_dir(root, name).join("logo.png");
    if logo.is_file() {
        return InstanceIcon::File(logo);
    }
    match detect_version(&VersionRef::new(root, name)).await {
        Ok(detected) => InstanceIcon::Asset(IconKind::from_detected(&detected)),
        Err(_) => InstanceIcon::Asset(IconKind::Broken),
    }
}

/// 可见版本：已安装版本保持原顺序，活动但不在目录里的版本按名字追加。
fn visible_versions(installed: &[String], mut active: Vec<String>) -> Vec<String> {
    active.sort();
    let mut names = installed.to_vec();
    for name in active {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// 等游戏退出；用户停止时先请求优雅退出，超过宽限期仍未退出再强杀。
fn spawn_monitor(
    session: GameSession,
    stop_rx: tokio::sync::oneshot::Receiver<()>,
    name: String,
    sender: ComponentSender<HomePage>,
) -> relm4::JoinHandle<()> {
    relm4::spawn(async move {
        let GameSession {
            mut monitor,
            launch,
        } = session;
        let (stopped, status) = tokio::select! {
            status = monitor.wait() => (false, status),
            signal = stop_rx => {
                if signal.is_ok() {
                    (true, monitor.stop(STOP_GRACE).await)
                } else {
                    // stop sender 被丢弃但页面还在收尾：等游戏自然退出，不要误杀。
                    (false, monitor.wait().await)
                }
            }
        };
        let status = status.map_err(|err| format!("{err:#}"));
        let log_path = monitor.log_path().map(Path::to_path_buf);
        let _ = sender.input_sender().send(HomeMsg::MonitorExited {
            name,
            stopped,
            status,
            launch,
            log_path,
        });
    })
}

/// 主页版本列表的监听策略。
struct VersionsWatch {
    versions: PathBuf,
}

impl WatchSpec for VersionsWatch {
    fn targets(&self) -> Vec<WatchTarget> {
        let mut targets = vec![WatchTarget::directory(self.versions.clone())];
        for version in version_dirs(&self.versions) {
            let Some(name) = version.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            targets.push(WatchTarget::file(version.join(format!("{name}.json"))));
            targets.push(WatchTarget::file(version.join("logo.png")));
            targets.push(WatchTarget::file(version.join(".dmcl").join("dmcl.json")));
        }
        targets
    }

    fn accepts(&self, event: &Event) -> bool {
        event_changes_versions(event, &self.versions)
    }
}

/// 只关心直接改变 `versions` 子项的事件：创建 / 删除 / 重命名；此外实例自己的
/// `.dmcl/dmcl.json` 变化（分类可能被手改或安装完成后写入）、`<name>/<name>.json`
/// 写入（目录到这时才算已安装版本）和 `logo.png` 写入（自定义图标）也要刷新列表。
///
/// 版本目录内部的其它文件写入、目录 metadata 变化、访问事件都不算列表变化。即使某个平台
/// 的 watcher 仍然把子目录里的事件送上来，这个过滤也能把它们挡掉。
fn event_changes_versions(event: &Event, versions: &Path) -> bool {
    let touches_versions = event
        .paths
        .iter()
        .any(|path| path == versions || path.parent() == Some(versions));
    let touches_instance_config = event
        .paths
        .iter()
        .any(|path| is_instance_config(path, versions));
    let touches_version_json = event
        .paths
        .iter()
        .any(|path| is_version_json(path, versions));
    let touches_logo = event
        .paths
        .iter()
        .any(|path| is_instance_logo(path, versions));
    if !touches_versions && !touches_instance_config && !touches_version_json && !touches_logo {
        return false;
    }
    if touches_instance_config || touches_version_json || touches_logo {
        return !matches!(event.kind, EventKind::Access);
    }
    matches!(
        event.kind,
        EventKind::Any
            | EventKind::Other
            | EventKind::Create
            | EventKind::Remove
            | EventKind::Modify
            | EventKind::Rename
            | EventKind::ModifyOther
    )
}

/// `versions/<name>/<name>.json`：没有它目录不算已安装版本，写入后列表要刷新。
fn is_version_json(path: &Path, versions: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    dir.parent() == Some(versions)
        && path.extension().is_some_and(|ext| ext == "json")
        && path.file_stem() == dir.file_name()
}

/// `versions/<name>/logo.png`：实例自定义图标，写入后磁贴要刷新。
fn is_instance_logo(path: &Path, versions: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "logo.png")
        && path.parent().and_then(Path::parent) == Some(versions)
}

/// `versions/<name>/.dmcl/dmcl.json`：实例自己的配置，分类变化要反映到分组。
///
/// `.dmcl` 目录本身出现或消失时也要同步监听集合。写入时会先写同目录的
/// `.dmcl-<pid>.json.tmp` 再 rename；不同平台的 watcher 对 rename 事件给出的路径不完全
/// 一致，所以临时文件的事件也算，debounce 之后读到的是最终文件。
fn is_instance_config(path: &Path, versions: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name == ".dmcl" {
        return dir.parent() == Some(versions);
    }
    let is_config =
        name == "dmcl.json" || (name.starts_with(".dmcl-") && name.ends_with(".json.tmp"));
    is_config
        && dir.file_name().is_some_and(|name| name == ".dmcl")
        && dir.parent().and_then(Path::parent) == Some(versions)
}

/// 版本目录事件静默后再重新扫描；安装 / 删除一次会制造一串事件。
const WATCH_DELAY: Duration = Duration::from_millis(200);
/// 停止游戏时等待优雅退出的最长时间，超时后强制结束。
const STOP_GRACE: Duration = Duration::from_secs(10);

/// 监听版本目录；出现相关变更并静默后重新扫描，不做固定轮询。
async fn watch_versions(root: PathBuf, sender: ComponentSender<HomePage>) {
    let versions = root.join("versions");
    let policy = VersionsWatch { versions };
    let mut watcher = match Watcher::new(WATCH_DELAY, policy) {
        Ok(watcher) => watcher,
        Err(err) => {
            let _ = sender
                .input_sender()
                .send(HomeMsg::WatchFailed(err.to_string()));
            return;
        }
    };

    loop {
        match watcher.next_change().await {
            Ok(paths) => {
                dmcl_cache::FILE_HASH_CACHE.invalidate_changed(&paths);
                if sender.input_sender().send(HomeMsg::Reload).is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = sender
                    .input_sender()
                    .send(HomeMsg::WatchFailed(err.to_string()));
                return;
            }
        }
    }
}

/// `versions/` 下的版本目录集合；目录不存在或读不了时为空。
fn version_dirs(versions: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(versions) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_type().ok()?.is_dir().then(|| entry.path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_versions_keep_installed_order_and_append_ghosts() {
        let installed = vec!["1.20.1".to_string(), "1.21".to_string()];
        let active = vec!["1.21".to_string(), "forgotten".to_string()];
        assert_eq!(
            visible_versions(&installed, active),
            vec![
                "1.20.1".to_string(),
                "1.21".to_string(),
                "forgotten".to_string()
            ]
        );

        assert_eq!(
            visible_versions(&[], vec!["b".to_string(), "a".to_string()]),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[tokio::test]
    async fn instance_icon_prefers_logo_and_falls_back_to_detection() {
        let root = std::env::temp_dir().join(format!("dmcl-home-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |name: &str, json: &str| {
            let dir = version_dir(&root, name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
        };

        write("custom", r#"{"id":"custom","type":"release"}"#);
        let logo = version_dir(&root, "custom").join("logo.png");
        std::fs::write(&logo, b"custom").unwrap();
        assert_eq!(
            load_instance_icon(&root, "custom").await,
            InstanceIcon::File(logo)
        );

        write("release", r#"{"id":"release","type":"release"}"#);
        assert_eq!(
            load_instance_icon(&root, "release").await,
            InstanceIcon::Asset(IconKind::Release)
        );

        write("unknown", r#"{"id":"unknown"}"#);
        assert_eq!(
            load_instance_icon(&root, "unknown").await,
            InstanceIcon::Asset(IconKind::Broken)
        );

        write("broken", "{");
        assert_eq!(
            load_instance_icon(&root, "broken").await,
            InstanceIcon::Asset(IconKind::Broken)
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn version_watch_targets_cover_versions_and_instance_files() {
        let root =
            std::env::temp_dir().join(format!("dmcl-home-watch-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("versions");
        let configured = version_dir(&root, "configured");
        let plain = version_dir(&root, "plain");
        std::fs::create_dir_all(configured.join(".dmcl")).unwrap();
        std::fs::create_dir_all(&plain).unwrap();

        let policy = VersionsWatch {
            versions: versions.clone(),
        };
        assert_eq!(
            policy.targets(),
            vec![
                WatchTarget::directory(versions),
                WatchTarget::file(configured.join("configured.json")),
                WatchTarget::file(configured.join("logo.png")),
                WatchTarget::file(configured.join(".dmcl/dmcl.json")),
                WatchTarget::file(plain.join("plain.json")),
                WatchTarget::file(plain.join("logo.png")),
                WatchTarget::file(plain.join(".dmcl/dmcl.json")),
            ]
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn watcher_only_cares_about_direct_version_entries() {
        let versions = Path::new("/mc/versions");
        let version = versions.join("1.20.1");
        let event = |kind: EventKind, path: PathBuf| Event {
            paths: vec![path],
            kind,
        };

        assert!(event_changes_versions(
            &event(EventKind::Create, version.clone()),
            versions
        ));
        assert!(event_changes_versions(
            &event(EventKind::Rename, version.clone()),
            versions
        ));

        // 实例自己的 dmcl.json 写入（例如分类变化）要刷新分组，即使只是数据修改。
        assert!(event_changes_versions(
            &event(EventKind::ModifyData, version.join(".dmcl/dmcl.json"),),
            versions
        ));

        // 分类写入用的临时文件也接受：rename 事件在不同平台给出的路径不一样。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join(".dmcl/.dmcl-1234.json.tmp"),),
            versions
        ));

        // `.dmcl` 目录出现 / 消失要同步监听集合。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join(".dmcl")),
            versions
        ));

        // 自定义图标写入也要刷新磁贴。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join("logo.png")),
            versions
        ));

        // 版本目录内部其它文件的写入不触发列表刷新。
        assert!(!event_changes_versions(
            &event(EventKind::ModifyData, version.join("mods/example.jar")),
            versions
        ));

        // 目录 metadata 变化也不代表版本列表变化。
        assert!(!event_changes_versions(
            &event(EventKind::ModifyMetadata, version),
            versions
        ));
    }
}
