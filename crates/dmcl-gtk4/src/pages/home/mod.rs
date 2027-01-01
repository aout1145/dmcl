//! 主页：一个 Minecraft 根目录下的已安装实例。
//!
//! 每个主页固定绑定一个根目录，并从程序启动起常驻。关闭标签只影响显示，
//! 不会结束游戏进程，也不会丢失运行状态；运行状态由本页管理的命令监视。
//!
//! 版本目录由 `dmcl-watch` 监听，相关变更静默后再重新读取列表，不做固定轮询。

mod category_section;
mod crash_report;
mod create_instance;
mod instance_card;
mod instance_warning;
mod java;
mod logic;
mod message;
mod relogin;
mod state;
mod watch;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::rc::Rc;

use relm4::adw;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use crate::app::page_host::TabTitle;
use crate::app::{ConfigRef, PageToast, Shell, config_store};
use crate::pages::download::modpack::ModpackImportDialog;
use crate::widgets::account_login::MicrosoftLogin;
use crate::widgets::instance_icon::InstanceIcon;
use dmcl_config::{ConfigError, LaunchConfig};

use category_section::CategorySection;
use crash_report::{CrashReport, CrashReportDialog};
use create_instance::CreateInstanceDialog;
use instance_card::CardOut;
use instance_warning::InstanceWarningDialog;
use state::RuntimeTable;

pub(crate) use message::{HomeMsg, HomeOut};

/// 主页的全局样式：底部胶囊操作栏、选中磁贴的高亮、右下角新建按钮。
pub(crate) const CSS: &str = "\
.dmcl-action-bar { border-radius: 9999px; padding: 4px; box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.18); }
.dmcl-instance-selected { background: color-mix(in srgb, currentColor 12%, transparent); border-radius: 12px; }
.dmcl-add-instance { min-width: 48px; min-height: 48px; border-radius: 9999px; box-shadow: 0 2px 8px 0 rgba(0, 0, 0, 0.24); }";

/// 等待重新登录后自动重试的一次启动。
struct PendingRelogin {
    name: String,
    launch: LaunchConfig,
}

/// 等待展示的实例配置警告。
struct PendingWarning {
    name: String,
    token: u64,
    launch: LaunchConfig,
    error: ConfigError,
}

pub(crate) struct HomePage {
    shell: Rc<Shell>,
    /// 共享配置的只读句柄；启动 / 安装时现读，始终是最新值。
    config: ConfigRef,
    root_path: PathBuf,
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
    /// 当前活动实例；状态转换由纯状态机管理。
    runtimes: RuntimeTable,
    /// 每次点击启动分配的编号，用来丢弃已经取消或过期的异步结果。
    next_launch_token: u64,
    /// 版本列表扫描代际；只接受最新一次扫描的结果。
    reload_generation: u64,
    /// 启动触发的微软重新登录窗口与待重试的启动。
    login: MicrosoftLogin,
    pending_relogin: Option<PendingRelogin>,
    /// 重新登录流程代次；旧凭据保存结果回来时用来丢弃过期流程。
    relogin_generation: u64,
    /// 创建实例对话框；同一时间只允许一个。
    create_dialog: Option<Controller<CreateInstanceDialog>>,
    /// 本地导入整合包对话框；同一时间只允许一个。
    modpack_dialog: Option<Controller<ModpackImportDialog>>,
    /// 实例配置警告对话框；多个警告按队列依次展示。
    warning_dialog: Option<Controller<InstanceWarningDialog>>,
    pending_warnings: VecDeque<PendingWarning>,
    /// 崩溃日志对话框；多个崩溃报告按队列依次展示。
    crash_dialog: Option<Controller<CrashReportDialog>>,
    pending_crashes: VecDeque<CrashReport>,
}

#[relm4::component(pub(crate))]
impl Component for HomePage {
    type Init = (Rc<Shell>, PathBuf, TabTitle);
    type Input = HomeMsg;
    type Output = HomeOut;
    type CommandOutput = message::HomeCmd;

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
                        set_margin_top: 24,
                        // 为底部悬浮操作栏和新建按钮留出空间。
                        set_margin_bottom: 80,
                        set_margin_start: 24,
                        set_margin_end: 24,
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
                set_margin_bottom: 24,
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
        (shell, root_path, tab): Self::Init,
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
        let model = HomePage {
            shell,
            config,
            root_path,
            page_toast: PageToast::new(&root_widget),
            sections,
            selected: None,
            // 首次扫描前先置 true，避免首帧闪一下空状态。
            loading: true,
            installed: Vec::new(),
            categories: HashMap::new(),
            icons: HashMap::new(),
            runtimes: RuntimeTable::new(),
            next_launch_token: 0,
            reload_generation: 0,
            login: MicrosoftLogin::new(),
            pending_relogin: None,
            relogin_generation: 0,
            create_dialog: None,
            modpack_dialog: None,
            warning_dialog: None,
            pending_warnings: VecDeque::new(),
            crash_dialog: None,
            pending_crashes: VecDeque::new(),
        };

        let sections_widget = model.sections.widget();
        let widgets = view_output!();
        sender.input(HomeMsg::Started);
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            HomeMsg::Started => {
                self.start_watch(&sender);
                self.start_reload(&sender);
            }
            HomeMsg::Reload => self.start_reload(&sender),
            HomeMsg::Select(name) => self.select(name),
            HomeMsg::Deselect => self.deselect(),
            HomeMsg::Launch(name) => self.launch_instance(name, &sender),
            HomeMsg::Toggle => self.toggle_selected(&sender),
            HomeMsg::Manage => {
                if let Some(name) = self.selected.clone() {
                    let categories = self.category_names();
                    let _ = sender.output(HomeOut::Manage { name, categories });
                }
            }
            HomeMsg::CreateInstance => self.open_create_dialog(&sender),
            HomeMsg::CreateCustom => {
                let categories = self.category_names();
                let _ = sender.output(HomeOut::CreateCustom { categories });
            }
            HomeMsg::ImportModpack => self.pick_modpack(&sender),
            HomeMsg::BrowseModpacks => {
                let categories = self.category_names();
                let _ = sender.output(HomeOut::BrowseModpacks { categories });
            }
            HomeMsg::ModpackPicked(path) => self.open_modpack_dialog(path, &sender),
            HomeMsg::ModpackDialogClosed => self.modpack_dialog = None,
            HomeMsg::CreateDialogClosed => self.create_dialog = None,
            HomeMsg::LaunchConfirmed {
                name,
                token,
                launch,
            } => self.launch_confirmed(name, token, launch, &sender),
            HomeMsg::LaunchCancelled { name, token } => self.launch_cancelled(&name, token),
            HomeMsg::WarningDialogClosed => self.close_warning_dialog(&sender),
            HomeMsg::CrashExportFinished(result) => match result {
                Ok(path) => self
                    .shell
                    .global_toast(&format!("已导出崩溃日志：{}", path.display())),
                Err(err) => self.shell.global_toast(&format!("导出崩溃日志失败：{err}")),
            },
            HomeMsg::CrashDialogClosed => self.close_crash_dialog(&sender),
            HomeMsg::Login(message) => self.handle_login(message, &sender),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            message::HomeCmd::Loaded { generation, result } => {
                self.handle_loaded(generation, result);
            }
            message::HomeCmd::VersionsChanged => self.start_reload(&sender),
            message::HomeCmd::WatchFailed(err) => {
                self.shell.global_toast(&format!("监听版本目录失败：{err}"));
            }
            message::HomeCmd::ConfigLoaded {
                name,
                token,
                loaded,
            } => self.handle_config_loaded(name, token, loaded, &sender),
            message::HomeCmd::LaunchFinished {
                name,
                token,
                outcome,
            } => self.handle_launch_finished(name, token, outcome, &sender),
            message::HomeCmd::MonitorExited {
                name,
                stopped,
                status,
                launch,
                log_path,
            } => self.handle_monitor_exited(name, stopped, status, launch, log_path, &sender),
            message::HomeCmd::ReloginCredentialSaved {
                generation,
                key,
                username,
                uuid,
                error,
            } => self.finish_relogin(generation, key, username, uuid, error, &sender),
        }
    }
}
