//! 顶层组件：窗口 + 标题栏 + 标签页；只做组装。
//!
//! 每个 root 的主页从启动起就常驻：关闭标签页只影响用户看到的标签，不销毁
//! `HomePage`。运行状态、watcher、选中项都由常驻的主页保留。
//!
//! 页面、首次设置向导（`setup`）与任务对话框（`tasks`）都是独立组件、各带自己的消息。
//! 一次性页面（实现 [`Page`](page_host::Page)）交给 [`PageHost`](page_host::PageHost) 懒创建；常驻页面由
//! [`PageSlot`](page_host::PageSlot) 直接持有。共享能力（跑任务、弹提示、打开任务对话框）
//! 在 [`Shell`] 里；共享配置是 [`config_store`] 里的全局单例，根组件负责初始化和订阅。
//! 这里没有实例业务逻辑。

mod background_tasks;
pub(crate) mod config_store;
pub(crate) mod config_warning;
mod header;
pub(crate) mod page_host;
pub(crate) mod renderer;
mod setup;
pub(crate) mod shell;
mod tasks;
mod toast;
pub(crate) mod update;

pub(crate) use config_store::ConfigRef;
pub(crate) use shell::Shell;
pub(crate) use toast::{PageToast, ToastService};
pub(crate) use update::{UpdateState, UpdateStore};

/// 打开「关于」对话框；标题栏菜单与首选项共用。
pub(crate) fn show_about(parent: &impl IsA<gtk::Widget>) {
    header::about::show(parent);
}

/// 主窗口；模态框与确认框都挂在它上面。优先取活动窗口，退回到应用唯一的窗口。
pub(crate) fn main_window() -> Option<gtk::Window> {
    let app = relm4::main_adw_application();
    app.active_window()
        .or_else(|| app.windows().first().cloned())
}

use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::ContentType;

use crate::config::{Config, ConfigError, Gtk4Renderer, LoadedConfig};
use crate::gui::gtk4::pages::download::common;
use crate::gui::gtk4::pages::download::content::{
    CSS as CONTENT_DOWNLOAD_CSS, ContentDownloadArgs, ContentDownloadOut, ContentDownloadPage,
    ContentMsg as ContentDownloadMsg, DownloadMsg as ContentDownloadSubMsg,
};
use crate::gui::gtk4::pages::download::custom::CustomPage;
use crate::gui::gtk4::pages::home::{HomeMsg, HomeOut, HomePage};
use crate::gui::gtk4::pages::settings::{
    APPEARANCE_CSS, InstanceMsg, InstanceOut, InstancePage, PreferencesMsg, PreferencesPage,
    apply_accent, apply_font_scale, apply_theme,
};
use crate::gui::gtk4::widgets::content_list::CSS as CONTENT_LIST_CSS;
use header::{Header, HeaderMsg, HeaderOut};
use page_host::{PageHost, PageSlot, TabTitle};
use setup::{SetupMsg, SetupOut, SetupWizard};
use tasks::{TaskCenter, TaskCenterOut, TaskMsg};
use toast::ToastHost;

/// 根组件收到的消息。
#[derive(Debug)]
enum AppMsg {
    Header(HeaderOut),
    Tasks(TaskCenterOut),
    /// 某个主页发出的动作；`root` 是创建该主页时捕获的 root，不需要跟踪当前选中的主页。
    Home {
        root: String,
        out: HomeOut,
    },
    /// 某个实例设置页的动作；`root` 是创建该页面时捕获的 root 名字。
    Instance {
        root: String,
        out: InstanceOut,
    },
    /// 某个内容下载页的关闭确认状态变化。
    ContentPendingDirty {
        id: u64,
        pending: bool,
    },
    /// 首次启动向导结束。
    Setup(SetupOut),
    /// 打开或聚焦首选项（应用级快捷键）。
    OpenPreferences,
    /// 打开「关于」对话框（主菜单的应用级 action）。
    About,
    /// 根组件首次进入事件循环后启动后台任务与配置订阅。
    Started,
    /// 页面改标签标题。
    SetTabTitle {
        id: u64,
        title: String,
    },
    /// 页面改标签图标。
    SetTabIcon {
        id: u64,
        icon_name: String,
    },
    /// 页面请求关闭自己的标签。
    CloseTab(u64),
    /// 用户或页面请求关闭某个标签，由根组件决定是否确认。
    TabCloseRequested(adw::TabPage),
    /// 关闭标签确认框的结果。
    TabCloseResult {
        page: adw::TabPage,
        discard: bool,
    },
    /// 关闭主窗口确认框确认放弃待下载内容。
    CloseMainConfirmed,
    /// 某个标签已经被移除；清理对应页面的标签句柄。
    TabClosed(adw::TabPage),
    /// 主窗口收到关闭请求。
    CloseRequested,
}

/// 根组件后台命令的结果。
#[derive(Debug)]
enum AppCmd {
    /// 共享配置改过了：补建新增 root 的主页，并刷新标题栏菜单。
    ConfigChanged,
    /// 启动时自动检查更新有了结果。
    UpdateChecked {
        generation: u64,
        result: Result<crate::update::UpdateCheck, String>,
    },
    /// 退出前窗口状态已落盘。
    WindowStateSaved(Result<(), String>),
}

/// 弹出放弃确认框，并把用户是否选择放弃交给回调。
fn confirm_discard(
    window: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    discard_label: &str,
    on_response: impl Fn(bool) + 'static,
) {
    let dialog = adw::AlertDialog::new(Some(heading), Some(body));
    dialog.add_response("cancel", "取消");
    dialog.add_response("discard", discard_label);
    dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");
    dialog.connect_response(None, move |dialog, response| {
        on_response(response == "discard");
        dialog.close();
    });
    dialog.present(Some(window));
}

/// 一个 root 的常驻主页。`name` 是创建时的 root 名字，用来和配置对齐。
struct HomeSlot {
    name: String,
    page: PageSlot<HomePage>,
}

/// 一个已打开的实例设置标签；`dirty` 由实例页通过输出上报，关闭标签前用来判断是否需要确认。
struct InstanceTab {
    tab: adw::TabPage,
    dirty: bool,
}

/// 一个已打开的内容下载标签；按 `(root, 实例名, 内容类型)` 固定复用。
struct ContentTab {
    tab: adw::TabPage,
    id: u64,
    pending_dirty: bool,
}

/// 标签的显示元数据；常驻页面的标题与图标在标签关闭后保留，重新打开时补写。
#[derive(Debug, Default)]
struct TabMeta {
    /// 常驻页面：关闭标签不丢弃元数据。
    persistent: bool,
    title: Option<String>,
    icon_name: Option<String>,
}

type ContentTabKey = (String, String, ContentType);

/// 根组件的退出阶段。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum QuitPhase {
    Running,
    /// 正在把窗口状态落盘，完成后销毁窗口。
    SavingWindowState,
}

struct AppModel {
    // 子组件靠持有 Controller 存活。
    _toast_host: Controller<ToastHost>,
    tasks_center: Controller<TaskCenter>,
    header: Controller<Header>,
    // 一次性页面的宿主：打开的 CustomPage / 内容下载页由它保活。
    page_host: PageHost,
    /// 已打开的实例设置页，键是 `(root 名字, 实例名)`，用来聚焦同一个实例而不是重复开标签。
    instance_tabs: HashMap<(String, String), InstanceTab>,
    /// 已打开的内容下载页，按 `(root 名字, 实例名, 内容类型)` 固定复用。
    content_tabs: HashMap<ContentTabKey, ContentTab>,
    /// 所有 root 的主页；关闭标签只清空槽位的标签句柄，组件继续存活。
    homes: Vec<HomeSlot>,
    /// 首选项：常驻页面，最多一个标签。
    preferences: PageSlot<PreferencesPage>,
    /// 首次启动的向导；完成后丢弃。
    setup: Option<Controller<SetupWizard>>,
    /// 启动时打开的主页名，向导切换默认目录时要关掉它的标签。
    startup_root: String,
    /// 启动时是否配置文件不存在；首次启动期间不打扰更新检查。
    first_run: bool,
    /// 打开「新实例」页与启动子组件时要用。
    shell: Rc<Shell>,
    /// 共享配置的只读句柄，始终指向当前那份配置。
    config: ConfigRef,
    /// 启动器更新状态与首选项共用。
    update_store: Rc<UpdateStore>,
    /// 所有标签的标题 / 图标元数据，键是标签 id。
    tab_meta: HashMap<u64, TabMeta>,
    /// 当前打开的标签页，键是标签 id。
    tab_pages: HashMap<u64, adw::TabPage>,
    next_tab_id: u64,
    /// 退出流程阶段；保存窗口状态期间忽略重复请求。
    quit: QuitPhase,
}

#[relm4::component(pub(crate))]
impl Component for AppModel {
    type Init = (Option<ConfigError>, String, bool);
    type Input = AppMsg;
    type Output = ();
    type CommandOutput = AppCmd;

    view! {
        adw::ApplicationWindow {
            set_application: Some(&relm4::main_adw_application()),
            set_title: Some("Dacite — Minecraft Launcher"),

            // 交给任务组件判断：没任务直接放行，有任务先确认。游戏进程是独立的，
            // 关闭窗口不会结束正在运行的游戏。
            connect_close_request[sender] => move |_| {
                let _ = sender.input_sender().send(AppMsg::CloseRequested);
                gtk::glib::Propagation::Stop
            },

            #[wrap(Some)]
            set_content = &adw::ToolbarView {
                // 标题栏（一行：根目录 / 标签页栏 / 任务主菜单 / 窗口按钮）
                add_top_bar: &header_widget,

                #[wrap(Some)]
                set_content = &gtk::Overlay {
                    #[local_ref]
                    tab_view_widget -> adw::TabView {},

                    // 主界面提示层：自制的堆叠 toast（AdwToastOverlay 一次只能显示一条）。
                    add_overlay: &toast_host_widget,
                },
            },
        }
    }

    fn init(
        (error, startup_root_name, first_run): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // 窗口 / 任务栏图标：按应用 ID 从图标主题取；打包时把 assets/icon.svg 装到
        // share/icons/hicolor 下，源码运行没有安装图标时 GTK 会退回默认图标。
        gtk::Window::set_default_icon_name("io.github.aout1145.DMCL");

        let config = config_store::store().config();
        let update_store = Rc::new(update::UpdateStore::new());
        let page_host = PageHost::new(adw::TabView::new());
        let tab_view = page_host.view.clone();

        // 应用级 action：主菜单项和应用快捷键共用同一组入口，避免菜单点击走另一条路径。
        register_menu_actions(&sender);

        // 标题栏是独立组件；需要页面宿主 / 任务组件的动作通过 HeaderOut 回来。
        let roots = config.read().roots();
        let header = Header::builder()
            .launch((tab_view.clone(), roots.clone()))
            .forward(sender.input_sender(), AppMsg::Header);
        let header_widget = header.widget().clone();

        // 提示层是独立组件，通过 ToastService 的发送端接收提示。
        let toast_host = ToastHost::builder().launch(()).detach();
        let toast_host_widget = toast_host.widget().clone();
        let toasts = ToastService::new(toast_host.sender().clone());

        let tab_view_widget = &tab_view;
        let widgets = view_output!();

        // 恢复上次关闭时的窗口状态；default size 会随用户拖动窗口自动更新。
        let (window_width, window_height, window_maximized) = {
            let config = config.read();
            (
                config.gtk4.window_width,
                config.gtk4.window_height,
                config.gtk4.window_maximized,
            )
        };
        if window_width > 0 && window_height > 0 {
            root.set_default_size(
                window_width.min(i32::MAX as u32) as i32,
                window_height.min(i32::MAX as u32) as i32,
            );
        }
        if window_maximized {
            root.maximize();
        }

        // 配置加载发生恢复时，等主窗口显示后弹窗说明结果与备份位置。
        if let Some(error) = error {
            let window = root.clone();
            gtk::glib::idle_add_local_once(move || config_warning::show(&window, &error));
        }

        // 任务对话框：组件本身就是那个模态窗口，自己管卡片/确认/提示/关闭清理。
        let tasks_center = TaskCenter::builder()
            .launch(toasts.clone())
            .forward(sender.input_sender(), AppMsg::Tasks);

        // 共享服务：任务入口 + 提示层
        let shell = Rc::new(Shell::new(tasks_center.sender().clone(), toasts));

        let mut next_tab_id = 0u64;
        let mut tab_meta = HashMap::new();

        // 所有 root 的主页从启动起就常驻；启动时只给默认 root 建标签页。
        let mut homes = Vec::new();
        for (name, path) in roots {
            let id = next_tab_id;
            next_tab_id += 1;
            tab_meta.insert(
                id,
                TabMeta {
                    persistent: true,
                    ..TabMeta::default()
                },
            );
            let tab = TabTitle::new(id, sender.input_sender().clone());
            let controller = HomePage::builder()
                .launch((shell.clone(), path, tab))
                .forward(sender.input_sender(), {
                    let name = name.clone();
                    move |out| AppMsg::Home {
                        root: name.clone(),
                        out,
                    }
                });
            homes.push(HomeSlot {
                name,
                page: PageSlot {
                    controller,
                    tab: None,
                    tab_id: id,
                },
            });
        }

        // 设置页同样是常驻页面；启动时创建，之后重复触发只聚焦已有标签。
        let preferences_id = next_tab_id;
        next_tab_id += 1;
        tab_meta.insert(
            preferences_id,
            TabMeta {
                persistent: true,
                ..TabMeta::default()
            },
        );
        let preferences_tab = TabTitle::new(preferences_id, sender.input_sender().clone());
        let preferences = PageSlot {
            controller: PreferencesPage::builder()
                .launch((shell.clone(), Rc::clone(&update_store), preferences_tab))
                .detach(),
            tab: None,
            tab_id: preferences_id,
        };

        // 首次启动（配置文件还不存在）时弹出设置向导；组件自己负责 present。
        let setup = if first_run {
            Some(
                SetupWizard::builder()
                    .launch((root, shell.clone()))
                    .forward(sender.input_sender(), AppMsg::Setup),
            )
        } else {
            None
        };

        // 标签被移除时只清掉各页面的标签句柄；常驻页面继续存活，运行状态不会丢。
        // 关闭主窗口时，`AdwTabView` 会在组件 runtime 关闭之后才 detach 标签页；此时
        // 清理已经没有意义，用 `send` 静默丢弃，避免接收端关闭后 panic。
        {
            let input = sender.input_sender().clone();
            tab_view.connect_page_detached(move |_, page, _| {
                let _ = input.send(AppMsg::TabClosed(page.clone()));
            });
        }
        {
            let input = sender.input_sender().clone();
            tab_view.connect_close_page(move |_, page| {
                let _ = input.send(AppMsg::TabCloseRequested(page.clone()));
                gtk::glib::Propagation::Stop
            });
        }

        let mut model = AppModel {
            _toast_host: toast_host,
            tasks_center,
            header,
            page_host,
            instance_tabs: HashMap::new(),
            content_tabs: HashMap::new(),
            homes,
            preferences,
            setup,
            startup_root: startup_root_name.clone(),
            first_run,
            shell,
            config,
            update_store,
            tab_meta,
            tab_pages: HashMap::new(),
            next_tab_id,
            quit: QuitPhase::Running,
        };
        model.open_home(&startup_root_name);

        // 其余后台任务与配置订阅等首条消息再启动。
        let _ = sender.input_sender().send(AppMsg::Started);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            AppMsg::Started => self.start(&sender),
            AppMsg::Header(HeaderOut::Tasks) => self.shell.open_tasks(),
            AppMsg::Header(HeaderOut::Home(name)) => self.open_home(&name),
            AppMsg::Setup(out) => match out {
                SetupOut::Finished => self.open_setup_root(&sender),
                SetupOut::Skipped => {}
                // 等对话框关闭动画结束再丢控制器，避免关闭期间点到已停止的组件。
                SetupOut::Closed => self.setup = None,
            },
            AppMsg::OpenPreferences => self.open_preferences(),
            AppMsg::About => show_about(root),
            AppMsg::Home {
                root: root_name,
                out: HomeOut::CreateCustom { categories },
            } => self.open_custom(&root_name, categories, &sender),
            AppMsg::Home {
                root: root_name,
                out: HomeOut::Manage { name, categories },
            } => self.open_instance(&root_name, name, categories, &sender),
            AppMsg::Instance {
                root: root_name,
                out,
            } => self.on_instance_out(&root_name, out, root, &sender),
            AppMsg::ContentPendingDirty { id, pending } => {
                if let Some(entry) = self.content_tabs.values_mut().find(|entry| entry.id == id) {
                    entry.pending_dirty = pending;
                }
            }
            AppMsg::Tasks(TaskCenterOut::RunningCount(count)) => {
                let _ = self.header.sender().send(HeaderMsg::SetRunningCount(count));
            }
            AppMsg::Tasks(TaskCenterOut::Quit) => self.save_window_state_and_quit(root, &sender),
            AppMsg::SetTabTitle { id, title } => self.set_tab_title(id, &title),
            AppMsg::SetTabIcon { id, icon_name } => self.set_tab_icon(id, &icon_name),
            AppMsg::CloseTab(id) => self.close_tab(id),
            AppMsg::TabCloseRequested(page) => self.on_tab_close_requested(page, root, &sender),
            AppMsg::TabCloseResult { page, discard } => {
                self.page_host.view.close_page_finish(&page, discard);
            }
            AppMsg::CloseMainConfirmed => {
                let _ = self.tasks_center.sender().send(TaskMsg::CloseMain);
            }
            AppMsg::TabClosed(page) => self.on_tab_closed(&page),
            AppMsg::CloseRequested => self.request_close_main(root, &sender),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match message {
            AppCmd::ConfigChanged => self.on_config_changed(&sender),
            AppCmd::UpdateChecked { generation, result } => {
                if !self.update_store.finish(generation, &result) {
                    return;
                }
                if let Ok(crate::update::UpdateCheck::Available(info)) = result {
                    update::show_dialog(root, &self.shell, &info, true);
                }
            }
            AppCmd::WindowStateSaved(result) => {
                if let Err(err) = result {
                    eprintln!("无法保存窗口状态：{err}");
                }
                root.destroy();
            }
        }
    }
}

impl AppModel {
    /// 启动配置订阅、后台补丁处理与自动更新检查。
    pub(super) fn start(&mut self, sender: &ComponentSender<Self>) {
        let mut changes = config_store::store().changes();
        sender.command(move |out, shutdown| async move {
            loop {
                tokio::select! {
                    changed = changes.changed() => {
                        if changed.is_err() || out.send(AppCmd::ConfigChanged).is_err() {
                            break;
                        }
                    }
                    _ = shutdown.clone().wait() => break,
                }
            }
        });

        let background_config = self.config.clone();
        sender.command(move |_, _| background_tasks::run(background_config));

        if self.first_run {
            return;
        }
        let (auto_check_updates, update_channel) = {
            let config = self.config.read();
            (
                config.launcher.auto_check_updates,
                config.launcher.update_channel,
            )
        };
        if auto_check_updates && let Some(generation) = self.update_store.begin_check() {
            sender.oneshot_command(async move {
                let result = crate::update::check_update(update_channel)
                    .await
                    .map_err(|err| format!("{err:#}"));
                AppCmd::UpdateChecked { generation, result }
            });
        }
    }

    pub(super) fn on_config_changed(&mut self, sender: &ComponentSender<Self>) {
        // roots 只增不减：新 root 补建常驻主页，删掉的保留页面；菜单按配置刷新。
        let roots = self.config.read().roots();
        self.sync_roots(roots, sender);
        for home in &self.homes {
            let _ = home.page.controller.sender().send(HomeMsg::ConfigChanged);
        }
        let _ = self
            .preferences
            .controller
            .sender()
            .send(PreferencesMsg::ConfigChanged);
        for entry in self.instance_tabs.values() {
            self.page_host
                .send::<InstancePage>(&entry.tab, InstanceMsg::ConfigChanged);
        }
        if let Some(setup) = &self.setup {
            let _ = setup.sender().send(SetupMsg::ConfigChanged);
        }
    }

    pub(super) fn alloc_tab(
        &mut self,
        persistent: bool,
        sender: &ComponentSender<Self>,
    ) -> (u64, TabTitle) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tab_meta.insert(
            id,
            TabMeta {
                persistent,
                ..TabMeta::default()
            },
        );
        (id, TabTitle::new(id, sender.input_sender().clone()))
    }

    pub(super) fn bind_tab(&mut self, id: u64, page: &adw::TabPage) {
        if let Some(meta) = self.tab_meta.get(&id) {
            if let Some(title) = &meta.title {
                page.set_title(title);
            }
            if let Some(icon_name) = &meta.icon_name {
                page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
            }
        }
        self.tab_pages.insert(id, page.clone());
    }

    pub(super) fn set_tab_title(&mut self, id: u64, title: &str) {
        if let Some(meta) = self.tab_meta.get_mut(&id) {
            meta.title = Some(title.to_string());
        }
        if let Some(page) = self.tab_pages.get(&id) {
            page.set_title(title);
        }
    }

    pub(super) fn set_tab_icon(&mut self, id: u64, icon_name: &str) {
        if let Some(meta) = self.tab_meta.get_mut(&id) {
            meta.icon_name = Some(icon_name.to_string());
        }
        if let Some(page) = self.tab_pages.get(&id) {
            page.set_icon(Some(&gtk::gio::ThemedIcon::new(icon_name)));
        }
    }

    pub(super) fn close_tab(&mut self, id: u64) {
        if let Some(page) = self.tab_pages.get(&id).cloned() {
            self.page_host.view.close_page(&page);
        }
    }

    /// 关闭主窗口：有待放弃的「需要确认」内容页时先确认，再进入任务退出流程。
    pub(super) fn request_close_main(
        &self,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let pending = self.content_tabs.values().any(|entry| entry.pending_dirty);
        if !pending {
            let _ = self.tasks_center.sender().send(TaskMsg::CloseMain);
            return;
        }
        let input = sender.input_sender().clone();
        confirm_discard(
            root,
            "放弃待下载内容？",
            "关闭主窗口会丢失待下载的内容",
            "放弃",
            move |discard| {
                if discard {
                    let _ = input.send(AppMsg::CloseMainConfirmed);
                }
            },
        );
    }

    pub(super) fn on_tab_close_requested(
        &self,
        page: adw::TabPage,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let instance_dirty = self
            .instance_tabs
            .values()
            .find(|entry| entry.tab == page)
            .is_some_and(|entry| entry.dirty);
        if instance_dirty {
            let input = sender.input_sender().clone();
            let page_for_reply = page;
            confirm_discard(
                root,
                "放弃未应用的更改？",
                "补丁或加载器更改尚未应用，关闭标签后会丢失。",
                "放弃更改",
                move |discard| {
                    let _ = input.send(AppMsg::TabCloseResult {
                        page: page_for_reply.clone(),
                        discard,
                    });
                },
            );
            return;
        }
        let pending_dirty = self
            .content_tabs
            .values()
            .find(|entry| entry.tab == page)
            .is_some_and(|entry| entry.pending_dirty);
        if pending_dirty {
            let input = sender.input_sender().clone();
            let page_for_reply = page;
            confirm_discard(
                root,
                "放弃待下载内容？",
                "关闭页面后会丢失待下载的内容",
                "放弃",
                move |discard| {
                    let _ = input.send(AppMsg::TabCloseResult {
                        page: page_for_reply.clone(),
                        discard,
                    });
                },
            );
            return;
        }
        self.page_host.view.close_page_finish(&page, true);
    }

    pub(super) fn on_tab_closed(&mut self, page: &adw::TabPage) {
        // 一次性页面：关闭即销毁。
        self.page_host.close(page);
        self.instance_tabs.retain(|_, entry| &entry.tab != page);
        self.content_tabs.retain(|_, entry| &entry.tab != page);
        // 常驻页面：只清空标签句柄，组件继续存活。
        for home in &mut self.homes {
            home.page.close(page);
        }
        self.preferences.close(page);
        let tab_id = self
            .tab_pages
            .iter()
            .find_map(|(id, tab)| (tab == page).then_some(*id));
        if let Some(id) = tab_id {
            self.tab_pages.remove(&id);
            if !self.tab_meta.get(&id).is_some_and(|meta| meta.persistent) {
                self.tab_meta.remove(&id);
            }
        }
        self.sync_header_homes();
    }

    /// 保存窗口宽高与最大化状态，写入完成后才销毁窗口。
    pub(super) fn save_window_state_and_quit(
        &mut self,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        if self.quit != QuitPhase::Running {
            return;
        }
        self.quit = QuitPhase::SavingWindowState;
        let (width, height) = root.default_size();
        let maximized = root.is_maximized();
        let saving = config_store::store().update_async(move |config| {
            // 0 表示 GTK 还没确定尺寸（例如窗口从未映射），保留上次的值。
            if width > 0 {
                config.gtk4.window_width = width as u32;
            }
            if height > 0 {
                config.gtk4.window_height = height as u32;
            }
            config.gtk4.window_maximized = maximized;
        });
        sender.oneshot_command(async move {
            AppCmd::WindowStateSaved(saving.await.map_err(|err| format!("{err:#}")))
        });
    }

    /// 打开或聚焦某个 root 的主页标签。
    pub(super) fn open_home(&mut self, name: &str) {
        let Some(index) = self.homes.iter().position(|home| home.name == name) else {
            self.shell
                .global_toast(&format!("配置里找不到主页：{name}"));
            return;
        };
        let tab_id = self.homes[index].page.tab_id;
        self.set_tab_title(tab_id, &home_tab_title(name));
        let new_page = self.homes[index].page.open(&self.page_host.view);
        if let Some(page) = new_page {
            self.bind_tab(tab_id, &page);
            // 隐藏期间目录可能已经变化；重新打开时补一次刷新。
            let _ = self.homes[index]
                .page
                .controller
                .sender()
                .send(HomeMsg::Reload);
        }
        self.sync_header_homes();
    }

    /// 打开或聚焦首选项。
    pub(super) fn open_preferences(&mut self) {
        let tab_id = self.preferences.tab_id;
        self.set_tab_title(tab_id, "首选项");
        if let Some(page) = self.preferences.open(&self.page_host.view) {
            self.bind_tab(tab_id, &page);
        }
    }

    /// 向导完成后切到当前默认目录的主页，并关掉启动时的初始主页标签。
    pub(super) fn open_setup_root(&mut self, sender: &ComponentSender<Self>) {
        let (default_root, roots) = {
            let config = self.config.read();
            (config.minecraft_root.clone(), config.roots())
        };
        // 向导里可能刚新增了目录；先把主页补建出来，再打开标签。
        self.sync_roots(roots, sender);

        if default_root != self.startup_root
            && let Some(home) = self
                .homes
                .iter()
                .find(|home| home.name == self.startup_root)
            && let Some(tab) = &home.page.tab
        {
            self.page_host.view.close_page(tab);
        }
        self.open_home(&default_root);
    }

    /// 新建实例页绑定到发出请求的主页 root，并带上主页已有分类的拷贝。
    pub(super) fn open_custom(
        &mut self,
        root_name: &str,
        categories: Vec<String>,
        sender: &ComponentSender<Self>,
    ) {
        let root_path = match self.config.read().root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        let (id, tab) = self.alloc_tab(false, sender);
        let shell = self.shell.clone();
        let page = self
            .page_host
            .open_page::<CustomPage>(tab, (shell, root_path, categories));
        self.bind_tab(id, &page);
    }

    /// 打开或聚焦某个实例的设置页；同一个 `(root, 实例名)` 只保留一个标签。
    pub(super) fn open_instance(
        &mut self,
        root_name: &str,
        name: String,
        categories: Vec<String>,
        sender: &ComponentSender<Self>,
    ) {
        let key = (root_name.to_string(), name.clone());
        if let Some(entry) = self.instance_tabs.get(&key) {
            self.page_host.view.set_selected_page(&entry.tab);
            return;
        }
        let root_path = match self.config.read().root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        let root = root_name.to_string();
        let (id, tab_title) = self.alloc_tab(false, sender);
        let shell = self.shell.clone();
        let page = self
            .page_host
            .open_page_with_output::<InstancePage, AppMsg>(
                tab_title,
                (shell, root_path, name, categories),
                sender.input_sender(),
                move |out| AppMsg::Instance {
                    root: root.clone(),
                    out,
                },
            );
        self.bind_tab(id, &page);
        self.instance_tabs.insert(
            key,
            InstanceTab {
                tab: page,
                dirty: false,
            },
        );
    }

    /// 处理实例设置页的改名 / 删除，同步标签索引。
    pub(super) fn on_instance_out(
        &mut self,
        root_name: &str,
        out: InstanceOut,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        match out {
            InstanceOut::Renamed { old, new } => {
                let old_key = (root_name.to_string(), old.clone());
                let new_key = (root_name.to_string(), new.clone());
                let previous = self
                    .instance_tabs
                    .remove(&old_key)
                    .and_then(|entry| self.instance_tabs.insert(new_key, entry));
                if let Some(previous) = previous {
                    self.page_host.view.close_page(&previous.tab);
                }

                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root_name && instance == &old)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let old_content_key = (root_name.to_string(), old.clone(), kind);
                    let Some(entry) = self.content_tabs.remove(&old_content_key) else {
                        continue;
                    };
                    self.page_host.send::<ContentDownloadPage>(
                        &entry.tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: new.clone(),
                        }),
                    );
                    let new_content_key = (root_name.to_string(), new.clone(), kind);
                    let previous = self.content_tabs.insert(new_content_key, entry);
                    if let Some(previous) = previous {
                        self.page_host.view.close_page(&previous.tab);
                    }
                }
            }
            InstanceOut::Deleted { name } => {
                let key = (root_name.to_string(), name.clone());
                if let Some(entry) = self.instance_tabs.remove(&key) {
                    self.page_host.view.close_page(&entry.tab);
                }
                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root_name && instance == &name)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let key = (root_name.to_string(), name.clone(), kind);
                    if let Some(entry) = self.content_tabs.remove(&key) {
                        self.page_host.view.close_page(&entry.tab);
                    }
                }
            }
            InstanceOut::Dirty { name, dirty } => {
                if let Some(entry) = self.instance_tabs.get_mut(&(root_name.to_string(), name)) {
                    entry.dirty = dirty;
                }
            }
            InstanceOut::DownloadContent {
                reference,
                kind,
                game_version,
                loader,
            } => {
                let key = (root_name.to_string(), reference.name.clone(), kind);
                if let Some(tab) = self.content_tabs.get(&key).map(|entry| entry.tab.clone()) {
                    self.page_host.send::<ContentDownloadPage>(
                        &tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: reference.name,
                        }),
                    );
                    self.page_host.view.set_selected_page(&tab);
                } else {
                    let mode = self.config.read().download.content_download_mode;
                    let (id, tab_title) = self.alloc_tab(false, sender);
                    let shell = self.shell.clone();
                    let page = self
                        .page_host
                        .open_page_with_output::<ContentDownloadPage, AppMsg>(
                            tab_title,
                            (
                                shell,
                                root.clone(),
                                ContentDownloadArgs {
                                    reference,
                                    kind,
                                    game_version,
                                    loader,
                                    mode,
                                },
                            ),
                            sender.input_sender(),
                            move |out| match out {
                                ContentDownloadOut::PendingDirty(pending) => {
                                    AppMsg::ContentPendingDirty { id, pending }
                                }
                            },
                        );
                    self.bind_tab(id, &page);
                    self.content_tabs.insert(
                        key,
                        ContentTab {
                            tab: page,
                            id,
                            pending_dirty: false,
                        },
                    );
                }
            }
        }
        if let Some(home) = self.homes.iter().find(|home| home.name == root_name) {
            let _ = home.page.controller.sender().send(HomeMsg::Reload);
        }
    }

    /// 配置里的 root 有增减：给新 root 补建主页，再把菜单交给标题栏。
    ///
    /// 只在新增时建页面——同名的 root 改路径不重建（页面已经按旧路径挂了 watcher），
    /// 删除 root 也不销毁页面，已经打开的标签保留。
    pub(super) fn sync_roots(
        &mut self,
        roots: Vec<(String, PathBuf)>,
        sender: &ComponentSender<Self>,
    ) {
        for (name, path) in &roots {
            if self.homes.iter().any(|home| &home.name == name) {
                continue;
            }
            let (id, tab) = self.alloc_tab(true, sender);
            let controller = HomePage::builder()
                .launch((self.shell.clone(), path.clone(), tab))
                .forward(sender.input_sender(), {
                    let name = name.clone();
                    move |out| AppMsg::Home {
                        root: name.clone(),
                        out,
                    }
                });
            self.homes.push(HomeSlot {
                name: name.clone(),
                page: PageSlot {
                    controller,
                    tab: None,
                    tab_id: id,
                },
            });
        }
        let _ = self.header.sender().send(HeaderMsg::SetRoots(roots));
    }

    pub(super) fn sync_header_homes(&self) {
        let mut open: Vec<String> = self
            .homes
            .iter()
            .filter(|home| home.page.tab.is_some())
            .map(|home| home.name.clone())
            .collect();
        open.sort();
        open.dedup();
        let _ = self.header.sender().send(HeaderMsg::SetOpenHomes(open));
    }
}

/// 注册主菜单项对应的应用级 action 与快捷键。
fn register_menu_actions(sender: &ComponentSender<AppModel>) {
    let app = relm4::main_adw_application();

    let action = gtk::gio::SimpleAction::new("preferences", None);
    let input = sender.input_sender().clone();
    action.connect_activate(move |_, _| {
        let _ = input.send(AppMsg::OpenPreferences);
    });
    app.add_action(&action);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);

    let action = gtk::gio::SimpleAction::new("about", None);
    let input = sender.input_sender().clone();
    action.connect_activate(move |_, _| {
        let _ = input.send(AppMsg::About);
    });
    app.add_action(&action);
}

fn home_tab_title(root_name: &str) -> String {
    format!("主页 · {root_name}")
}

/// 启动 GTK4 界面；窗口关闭前一直阻塞在主线程。
pub(crate) fn run(
    loaded: LoadedConfig,
    startup_root: String,
    renderer: Option<Gtk4Renderer>,
) -> anyhow::Result<()> {
    // 只有配置文件确实不存在才算首次启动；权限等其它错误交给配置警告处理。
    let first_run = std::fs::metadata(Config::path())
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound);
    // 配置只读一次，之后所有页面都从全局仓库取；加载警告留给根组件弹窗。
    let LoadedConfig { config, error } = loaded;
    // 渲染器要在 GTK 初始化前选定，`RelmApp::new` 里就会调用 `gtk::init()`。
    // 命令行只覆盖本次运行，不写回配置。
    renderer::apply(renderer.unwrap_or(config.gtk4.renderer));
    config_store::init(config);
    // 只把程序名传给 GApplication：`dacite gui` 里的 `gui` 是给我们自己解析的，
    // 别让它被当成要打开的文件（否则 GLib 会警告 "can not open files"）。
    let mut args: Vec<String> = std::env::args().take(1).collect();
    if args.is_empty() {
        args.push("dacite".to_string());
    }
    let app = RelmApp::new("io.github.aout1145.DMCL").with_args(args);
    // 在构建窗口之前落到 libadwaita，避免先用系统样式画一帧再切换。
    let (theme, accent, font_scale) = {
        let config = config_store::store().config();
        let config = config.read();
        (
            config.gtk4.theme,
            config.gtk4.accent,
            config.gtk4.font_scale,
        )
    };
    apply_theme(theme);
    apply_accent(accent);
    apply_font_scale(font_scale);
    // 各模块自带自己的全局 CSS，这里统一挂上。
    for css in [
        header::CSS,
        APPEARANCE_CSS,
        CONTENT_LIST_CSS,
        crate::gui::gtk4::pages::home::CSS,
        crate::gui::gtk4::pages::settings::CSS,
        common::CSS,
        CONTENT_DOWNLOAD_CSS,
        tasks::CSS,
        toast::CSS,
        config_warning::CSS,
    ] {
        relm4::set_global_css_with_priority(css, relm4::gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    app.run::<AppModel>((error, startup_root, first_run));
    Ok(())
}
