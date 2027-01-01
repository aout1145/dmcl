//! 顶层组件：窗口 + 标题栏 + 标签页；只做组装。
//!
//! 每个 root 的主页从启动起就常驻：关闭标签页只影响用户看到的标签，不销毁
//! `HomePage`。运行状态、watcher、选中项都由常驻的主页保留。
//!
//! 页面、首次设置向导（`setup`）与任务对话框（`tasks`）都是独立组件、各带自己的消息。
//! 一次性页面（实现 [`Page`](page_host::Page)）交给 [`PageHost`](page_host::PageHost) 懒创建；常驻页面由
//! [`PageSlot`](page_host::PageSlot) 直接持有。共享能力（跑任务、弹提示、打开任务对话框）
//! 在 [`Shell`] 里；共享配置是 [`config_store`] 里的全局单例，组件直接在 `init` 里订阅。
//! 这里没有实例业务逻辑。

mod background_tasks;
pub(crate) mod config_store;
pub(crate) mod config_warning;
mod entry;
mod header;
mod lifecycle;
pub(crate) mod page_host;
mod pages;
pub(crate) mod renderer;
mod setup;
pub(crate) mod shell;
mod tabs;
mod tasks;
mod toast;
pub(crate) mod update;
#[cfg(windows)]
mod window_animation;

pub(crate) use config_store::ConfigRef;
pub(crate) use shell::Shell;
pub(crate) use toast::{PageToast, ToastService};
pub(crate) use update::{UpdateState, UpdateStore};

pub(crate) use entry::run;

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
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::ContentType;

use crate::pages::home::{HomeOut, HomePage};
use crate::pages::settings::{InstanceOut, PreferencesPage};
use dmcl_config::ConfigError;
use header::{Header, HeaderMsg, HeaderOut};
use page_host::{PageHost, PageSlot, TabTitle};
use setup::{SetupOut, SetupWizard};
use tabs::tab_id;
use tasks::{TaskCenter, TaskCenterOut};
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
    /// 首次启动向导结束。
    Setup(SetupOut),
    /// 共享配置改过了：补建新增 root 的主页并刷新标题栏菜单。
    ConfigChanged,
    /// 打开或聚焦首选项（应用级快捷键）。
    OpenPreferences,
    /// 第二次启动请求把已有窗口带到前台。
    Activate,
    /// 打开「关于」对话框（主菜单的应用级 action）。
    About,
    /// 根组件首次进入事件循环后启动后台任务。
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
    TabCloseRequested(u64),
    /// 关闭标签确认框的结果。
    TabCloseResult {
        id: u64,
        discard: bool,
    },
    /// 某个标签已经被移除；清理对应页面的标签句柄。
    TabClosed(u64),
    /// 主窗口收到关闭请求。
    CloseRequested,
}

/// 根组件后台命令的结果。
#[derive(Debug)]
enum AppCmd {
    /// 启动时自动检查更新有了结果。
    UpdateChecked {
        generation: u64,
        result: Result<crate::update::UpdateCheck, String>,
    },
    /// 退出前窗口状态已落盘。
    WindowStateSaved(Result<(), String>),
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
}

/// 一条标签记录：打开时保存实际标签页；常驻页面的标题与图标在标签关闭后保留，重新打开时补写。
#[derive(Debug, Default)]
struct TabEntry {
    /// 常驻页面：关闭标签不丢弃元数据。
    persistent: bool,
    title: Option<String>,
    icon_name: Option<String>,
    /// 当前打开的标签页；关闭后为 `None`。
    page: Option<adw::TabPage>,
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
    /// 所有标签的记录，键是标签 id。
    tabs: HashMap<u64, TabEntry>,
    next_tab_id: u64,
    /// 退出流程阶段；保存窗口状态期间忽略重复请求。
    quit: QuitPhase,
}

#[relm4::component(pub(crate))]
impl Component for AppModel {
    type Init = (Option<ConfigError>, String, bool, crate::ActivateRegistrar);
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
        (error, startup_root_name, first_run, register_activate): Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        // 窗口 / 任务栏图标：按应用 ID 从图标主题取；打包时把 assets/icon.svg 装到
        // share/icons/hicolor 下，源码运行没有安装图标时 GTK 会退回默认图标。
        gtk::Window::set_default_icon_name("io.github.aout1145.DMCL");
        // Windows 的 CSD 会去掉 DWM 过渡动画所需样式位，在首次显示前补回。
        #[cfg(windows)]
        window_animation::enable(root.upcast_ref());

        let input = sender.input_sender().clone();
        register_activate(Arc::new(move || {
            let input = input.clone();
            gtk::glib::MainContext::default().invoke(move || {
                let _ = input.send(AppMsg::Activate);
            });
        }));

        let config = config_store::store().config();
        config.subscribe(sender.input_sender(), |_| AppMsg::ConfigChanged);
        let update_store = Rc::new(update::UpdateStore::new());
        let page_host = PageHost::new(adw::TabView::new());
        let tab_view = page_host.view.clone();

        // 应用级 action：主菜单项和应用快捷键共用同一组入口，避免菜单点击走另一条路径。
        entry::register_menu_actions(&sender);

        // 标题栏是独立组件；需要页面宿主 / 任务组件的动作通过 HeaderOut 回来。
        let roots = config.read().minecraft.roots();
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
        let mut tabs = HashMap::new();

        // 所有 root 的主页从启动起就常驻；启动时只给默认 root 建标签页。
        let mut homes = Vec::new();
        for (name, path) in roots {
            let id = next_tab_id;
            next_tab_id += 1;
            tabs.insert(
                id,
                TabEntry {
                    persistent: true,
                    ..TabEntry::default()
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
        tabs.insert(
            preferences_id,
            TabEntry {
                persistent: true,
                ..TabEntry::default()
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
                if let Some(id) = tab_id(page) {
                    let _ = input.send(AppMsg::TabClosed(id));
                }
            });
        }
        {
            let input = sender.input_sender().clone();
            tab_view.connect_close_page(move |_, page| {
                if let Some(id) = tab_id(page) {
                    let _ = input.send(AppMsg::TabCloseRequested(id));
                }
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
            tabs,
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
            AppMsg::ConfigChanged => self.on_config_changed(&sender),
            AppMsg::Header(HeaderOut::Tasks) => self.shell.open_tasks(),
            AppMsg::Header(HeaderOut::Home(name)) => self.open_home(&name),
            AppMsg::Setup(out) => match out {
                SetupOut::Finished => self.open_setup_root(&sender),
                SetupOut::Skipped => {}
                // 等对话框关闭动画结束再丢控制器，避免关闭期间点到已停止的组件。
                SetupOut::Closed => self.setup = None,
            },
            AppMsg::OpenPreferences => self.open_preferences(),
            AppMsg::Activate => root.present(),
            AppMsg::About => show_about(root),
            AppMsg::Home {
                root: root_name,
                out: HomeOut::CreateCustom { categories },
            } => self.open_custom(&root_name, categories, &sender),
            AppMsg::Home {
                root: root_name,
                out: HomeOut::BrowseModpacks { categories },
            } => self.open_modpack_browse(&root_name, categories, root.clone(), &sender),
            AppMsg::Home {
                root: root_name,
                out: HomeOut::Manage { name, categories },
            } => self.open_instance(&root_name, name, categories, &sender),
            AppMsg::Instance {
                root: root_name,
                out,
            } => self.on_instance_out(&root_name, out, root, &sender),
            AppMsg::Tasks(TaskCenterOut::RunningCount(count)) => {
                let _ = self.header.sender().send(HeaderMsg::SetRunningCount(count));
            }
            AppMsg::Tasks(TaskCenterOut::Quit) => self.save_window_state_and_quit(root, &sender),
            AppMsg::SetTabTitle { id, title } => self.set_tab_title(id, &title),
            AppMsg::SetTabIcon { id, icon_name } => self.set_tab_icon(id, &icon_name),
            AppMsg::CloseTab(id) => self.close_tab(id),
            AppMsg::TabCloseRequested(id) => self.on_tab_close_requested(id, root, &sender),
            AppMsg::TabCloseResult { id, discard } => {
                if let Some(page) = self.tabs.get(&id).and_then(|entry| entry.page.clone()) {
                    self.page_host.view.close_page_finish(&page, discard);
                }
            }
            AppMsg::TabClosed(id) => self.on_tab_closed(id),
            AppMsg::CloseRequested => self.request_close_main(root, &sender),
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        root: &Self::Root,
    ) {
        match message {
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
