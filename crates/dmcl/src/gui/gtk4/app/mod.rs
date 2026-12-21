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

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use relm4::Sender;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::ContentType;

use crate::config::{Config, ConfigError, Gtk4Renderer, LoadedConfig};
use crate::gui::gtk4::pages::download::common;
use crate::gui::gtk4::pages::download::content::{
    CSS as CONTENT_DOWNLOAD_CSS, ContentDownloadArgs, ContentDownloadPage,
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
    /// 共享配置改过了：补建新增 root 的主页，并刷新标题栏菜单。
    ConfigChanged,
    /// 首次启动向导结束。
    Setup(SetupOut),
    /// 打开或聚焦首选项（应用级快捷键）。
    OpenPreferences,
    /// 打开「关于」对话框（主菜单的应用级 action）。
    About,
    /// 启动时自动检查更新有了结果。
    UpdateChecked(Result<crate::update::UpdateCheck, String>),
    /// 某个标签已经被移除；清理对应页面的标签句柄。
    TabClosed(adw::TabPage),
    /// 主窗口收到关闭请求。
    CloseRequested,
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

/// 关闭标签前弹出确认框；确认丢弃后完成关闭。
fn confirm_close(
    view: &adw::TabView,
    page: &adw::TabPage,
    window: &impl IsA<gtk::Widget>,
    heading: &str,
    body: &str,
    discard_label: &str,
) {
    let view = view.clone();
    let page = page.clone();
    confirm_discard(window, heading, body, discard_label, move |discard| {
        view.close_page_finish(&page, discard);
    });
}

/// 一个 root 的常驻主页。`name` 是创建时的 root 名字，用来和配置对齐。
struct HomeSlot {
    name: String,
    page: PageSlot<HomePage>,
}

/// 一个已打开的实例设置标签；`dirty` 由实例页维护，关闭标签前用来判断是否需要确认。
struct InstanceTab {
    tab: adw::TabPage,
    dirty: Rc<Cell<bool>>,
}

/// 一个已打开的内容下载标签；按 `(root, 实例名, 内容类型)` 固定复用。
struct ContentTab {
    tab: adw::TabPage,
    pending_dirty: Rc<Cell<bool>>,
}

type ContentTabKey = (String, String, ContentType);
type ContentTabs = Rc<RefCell<HashMap<ContentTabKey, ContentTab>>>;

struct AppModel {
    // 子组件靠持有 Controller 存活。
    _tasks: Controller<TaskCenter>,
    header: Controller<Header>,
    /// 任务入口：标题栏的「任务」按钮转发给任务组件。
    tasks: Sender<TaskMsg>,
    // 一次性页面的宿主：打开的 CustomPage 由它保活。
    page_host: Rc<PageHost>,
    /// 已打开的实例设置页，键是 `(root 名字, 实例名)`，用来聚焦同一个实例而不是重复开标签。
    instance_tabs: Rc<RefCell<HashMap<(String, String), InstanceTab>>>,
    /// 已打开的内容下载页，按 `(root 名字, 实例名, 内容类型)` 固定复用。
    content_tabs: ContentTabs,
    /// 所有 root 的主页；关闭标签只清空槽位的标签句柄，组件继续存活。
    homes: Vec<HomeSlot>,
    /// 首选项：常驻页面，最多一个标签。
    preferences: PageSlot<PreferencesPage>,
    /// 首次启动的向导；完成后丢弃。
    setup: Option<Controller<SetupWizard>>,
    /// 启动时打开的主页名，向导切换默认目录时要关掉它的标签。
    startup_root: String,
    /// 打开「新实例」页时要用。
    shell: Rc<Shell>,
    /// 共享配置的只读句柄，始终指向当前那份配置。
    config: ConfigRef,
    tab_view: adw::TabView,
    /// 主窗口：任务组件确认可以退出后销毁它。
    window: adw::ApplicationWindow,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for AppModel {
    type Init = (Option<ConfigError>, String, bool);
    type Input = AppMsg;
    type Output = ();

    view! {
        adw::ApplicationWindow {
            set_application: Some(&relm4::main_adw_application()),
            set_title: Some("Dacite — Minecraft Launcher"),

            // 交给任务组件判断：没任务直接放行，有任务先确认。游戏进程是独立的，
            // 关闭窗口不会结束正在运行的游戏。
            connect_close_request[sender] => move |_| {
                sender.input(AppMsg::CloseRequested);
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
                    #[name(toast_layer)]
                    add_overlay = &gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 6,
                        set_halign: gtk::Align::Start,
                        set_valign: gtk::Align::End,
                        set_margin_start: 18,
                        set_margin_bottom: 18,
                    },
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

        // 全局仓库已在 `run` 里初始化；配置变更只由根组件监听，再分发给各页面。
        let config = config_store::store().config();
        let mut changes = config_store::store().changes();
        let change_sender = sender.clone();
        relm4::spawn_local(async move {
            while changes.changed().await.is_ok() {
                if change_sender
                    .input_sender()
                    .send(AppMsg::ConfigChanged)
                    .is_err()
                {
                    break;
                }
            }
        });
        let tab_view = adw::TabView::new();

        // 页面宿主：只负责 CustomPage 这类关闭即销毁的一次性页面。
        let page_host = Rc::new(PageHost::new(tab_view.clone()));

        // 应用级 action：主菜单项和应用快捷键共用同一组入口，避免菜单点击走另一条路径。
        register_menu_actions(&sender);

        // 标题栏是独立组件；需要页面宿主 / 任务组件的动作通过 HeaderOut 回来。
        let roots = config.read().roots();
        let header = Header::builder()
            .launch((tab_view.clone(), root.clone(), roots))
            .forward(sender.input_sender(), AppMsg::Header);
        let header_widget = header.widget().clone();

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
        let toasts = ToastService::new(widgets.toast_layer.clone());
        let tasks = TaskCenter::builder()
            .launch((root.clone(), toasts.clone()))
            .forward(sender.input_sender(), AppMsg::Tasks);

        // 共享服务：任务入口 + 提示层
        let shell = Rc::new(Shell::new(tasks.sender().clone(), toasts));
        let tasks_sender = tasks.sender().clone();

        // 所有 root 的主页从启动起就常驻；启动时只给默认 root 建标签页。
        let roots = config.read().roots();
        let mut homes = Vec::new();
        for (name, path) in roots {
            let tab_title = TabTitle::default();
            let controller = HomePage::builder()
                .launch((shell.clone(), path, root.clone(), tab_title.clone()))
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
                    tab_title,
                },
            });
        }

        // 启动后在后台检查并静默升级已安装实例的内置补丁。
        background_tasks::spawn(config.clone());

        // 设置页同样是常驻页面；启动时创建，之后重复触发只聚焦已有标签。
        let update_store = Rc::new(update::UpdateStore::new());
        let tab_title = TabTitle::default();
        let preferences = PageSlot {
            controller: PreferencesPage::builder()
                .launch((shell.clone(), Rc::clone(&update_store), tab_title.clone()))
                .detach(),
            tab: None,
            tab_title,
        };

        // 首次启动（配置文件还不存在）时弹出设置向导；组件自己负责 present。
        let setup = if first_run {
            Some(
                SetupWizard::builder()
                    .launch((root.clone(), shell.clone()))
                    .forward(sender.input_sender(), AppMsg::Setup),
            )
        } else {
            None
        };

        // 标签被移除时只清掉各页面的标签句柄；常驻页面继续存活，运行状态不会丢。
        // 关闭主窗口时，`AdwTabView` 会在组件 runtime 关闭之后才 detach 标签页；此时
        // 清理已经没有意义，用 `send` 静默丢弃，避免 `input()` 因 receiver 已关闭而 panic。
        {
            let input = sender.input_sender().clone();
            tab_view.connect_page_detached(move |_, page, _| {
                let _ = input.send(AppMsg::TabClosed(page.clone()));
            });
        }
        let instance_tabs = Rc::new(RefCell::new(HashMap::<(String, String), InstanceTab>::new()));
        let content_tabs: ContentTabs = Rc::new(RefCell::new(HashMap::new()));
        {
            let tabs = Rc::clone(&instance_tabs);
            let content = Rc::clone(&content_tabs);
            let window = root.clone();
            tab_view.connect_close_page(move |view, page| {
                let instance_dirty = tabs
                    .borrow()
                    .values()
                    .find(|entry| &entry.tab == page)
                    .is_some_and(|entry| entry.dirty.get());
                if instance_dirty {
                    confirm_close(
                        view,
                        page,
                        &window,
                        "放弃未应用的更改？",
                        "补丁或加载器更改尚未应用，关闭标签后会丢失。",
                        "放弃更改",
                    );
                    return gtk::glib::Propagation::Stop;
                }
                let pending_dirty = content
                    .borrow()
                    .values()
                    .find(|entry| &entry.tab == page)
                    .is_some_and(|entry| entry.pending_dirty.get());
                if pending_dirty {
                    confirm_close(
                        view,
                        page,
                        &window,
                        "放弃待下载内容？",
                        "关闭页面后会丢失待下载的内容",
                        "放弃",
                    );
                    return gtk::glib::Propagation::Stop;
                }
                gtk::glib::Propagation::Proceed
            });
        }

        let (auto_check_updates, update_channel) = {
            let config = config.read();
            (
                config.launcher.auto_check_updates,
                config.launcher.update_channel,
            )
        };

        let mut model = AppModel {
            _tasks: tasks,
            header,
            tasks: tasks_sender,
            page_host,
            instance_tabs,
            content_tabs,
            homes,
            preferences,
            setup,
            startup_root: startup_root_name.clone(),
            shell,
            config,
            tab_view,
            window: root,
        };
        model.open_home(&startup_root_name);

        // 启动后在后台检查启动器更新；首次启动向导期间不打扰。
        if !first_run
            && auto_check_updates
            && let Some(generation) = update_store.begin_check()
        {
            let input = sender.input_sender().clone();
            let store = Rc::clone(&update_store);
            let (tx, rx) = tokio::sync::oneshot::channel();
            relm4::spawn(async move {
                let result = crate::update::check_update(update_channel)
                    .await
                    .map_err(|err| format!("{err:#}"));
                let _ = tx.send(result);
            });
            relm4::spawn_local(async move {
                if let Ok(result) = rx.await
                    && store.finish(generation, &result)
                {
                    let _ = input.send(AppMsg::UpdateChecked(result));
                }
            });
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            AppMsg::Header(HeaderOut::Tasks) => {
                let _ = self.tasks.send(TaskMsg::Open);
            }
            AppMsg::Header(HeaderOut::Home(name)) => self.open_home(&name),
            AppMsg::ConfigChanged => {
                // roots 只增不减：新 root 补建常驻主页，删掉的保留页面；菜单按配置刷新。
                let roots = self.config.read().roots();
                self.sync_roots(roots, &sender);
                for home in &self.homes {
                    let _ = home.page.controller.sender().send(HomeMsg::ConfigChanged);
                }
                let _ = self
                    .preferences
                    .controller
                    .sender()
                    .send(PreferencesMsg::ConfigChanged);
                for entry in self.instance_tabs.borrow().values() {
                    self.page_host
                        .send::<InstancePage>(&entry.tab, InstanceMsg::ConfigChanged);
                }
                if let Some(setup) = &self.setup {
                    let _ = setup.sender().send(SetupMsg::ConfigChanged);
                }
            }
            AppMsg::Setup(out) => match out {
                SetupOut::Finished => self.open_setup_root(&sender),
                SetupOut::Skipped => {}
                // 等对话框关闭动画结束再丢控制器，避免关闭期间点到已停止的组件。
                SetupOut::Closed => self.setup = None,
            },
            AppMsg::OpenPreferences => self.open_preferences(),
            AppMsg::About => {
                let _ = self.header.sender().send(HeaderMsg::About);
            }
            AppMsg::Home {
                root,
                out: HomeOut::CreateCustom { categories },
            } => self.open_custom(&root, categories),
            AppMsg::Home {
                root,
                out: HomeOut::Manage { name, categories },
            } => self.open_instance(&root, name, categories, &sender),
            AppMsg::Instance { root, out } => self.on_instance_out(&root, out),
            AppMsg::Tasks(TaskCenterOut::RunningCount(count)) => {
                let _ = self.header.sender().send(HeaderMsg::SetRunningCount(count));
            }
            AppMsg::Tasks(TaskCenterOut::Quit) => self.save_window_state_and_quit(),
            AppMsg::UpdateChecked(Ok(crate::update::UpdateCheck::Available(info))) => {
                update::show_dialog(&self.window, &self.shell, &info, true);
            }
            AppMsg::UpdateChecked(_) => {}
            AppMsg::TabClosed(page) => {
                // 一次性页面：关闭即销毁。
                self.page_host.close(&page);
                // 实例设置页同样关闭即销毁。
                self.instance_tabs
                    .borrow_mut()
                    .retain(|_, entry| entry.tab != page);
                self.content_tabs
                    .borrow_mut()
                    .retain(|_, entry| entry.tab != page);
                // 常驻页面：只清空标签句柄，组件继续存活。
                for home in &mut self.homes {
                    home.page.close(&page);
                }
                self.preferences.close(&page);
                self.sync_header_homes();
            }
            AppMsg::CloseRequested => self.request_close_main(),
        }
    }
}

impl AppModel {
    /// 关闭主窗口：有待放弃的「需要确认」内容页时先确认，再进入任务退出流程。
    fn request_close_main(&self) {
        let pending = self
            .content_tabs
            .borrow()
            .values()
            .any(|entry| entry.pending_dirty.get());
        if !pending {
            let _ = self.tasks.send(TaskMsg::CloseMain);
            return;
        }
        let tasks = self.tasks.clone();
        confirm_discard(
            &self.window,
            "放弃待下载内容？",
            "关闭主窗口会丢失待下载的内容",
            "放弃",
            move |discard| {
                if discard {
                    let _ = tasks.send(TaskMsg::CloseMain);
                }
            },
        );
    }

    /// 保存窗口宽高与最大化状态，写入完成后才销毁窗口。
    fn save_window_state_and_quit(&self) {
        let (width, height) = self.window.default_size();
        let maximized = self.window.is_maximized();
        let window = self.window.clone();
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
        relm4::spawn_local(async move {
            if let Err(err) = saving.await {
                eprintln!("无法保存窗口状态：{err:#}");
            }
            window.destroy();
        });
    }

    /// 打开或聚焦某个 root 的主页标签。
    fn open_home(&mut self, name: &str) {
        let Some(home) = self.homes.iter_mut().find(|home| home.name == name) else {
            self.shell
                .global_toast(&format!("配置里找不到主页：{name}"));
            return;
        };
        let reopen = home.page.tab.is_none();
        home.page.open(&self.tab_view, &home_tab_title(name));
        if reopen {
            // 隐藏期间目录可能已经变化；重新打开时补一次刷新。
            let _ = home.page.controller.sender().send(HomeMsg::Reload);
        }
        self.sync_header_homes();
    }

    /// 打开或聚焦首选项。
    fn open_preferences(&mut self) {
        self.preferences.open(&self.tab_view, "首选项");
    }

    /// 向导完成后切到当前默认目录的主页，并关掉启动时的初始主页标签。
    fn open_setup_root(&mut self, sender: &ComponentSender<Self>) {
        let root = self.config.read().minecraft_root.clone();
        let roots = self.config.read().roots();
        // 向导里可能刚新增了目录；先把主页补建出来，再打开标签。
        self.sync_roots(roots, sender);

        if root != self.startup_root
            && let Some(home) = self
                .homes
                .iter()
                .find(|home| home.name == self.startup_root)
            && let Some(tab) = &home.page.tab
        {
            self.tab_view.close_page(tab);
        }
        self.open_home(&root);
    }

    /// 新建实例页绑定到发出请求的主页 root，并带上主页已有分类的拷贝。
    fn open_custom(&mut self, root_name: &str, categories: Vec<String>) {
        let root_path = match self.config.read().root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        self.page_host
            .open_page::<CustomPage>((self.shell.clone(), root_path, categories));
    }

    /// 打开或聚焦某个实例的设置页；同一个 `(root, 实例名)` 只保留一个标签。
    fn open_instance(
        &mut self,
        root_name: &str,
        name: String,
        categories: Vec<String>,
        sender: &ComponentSender<Self>,
    ) {
        let key = (root_name.to_string(), name.clone());
        if let Some(entry) = self.instance_tabs.borrow().get(&key) {
            self.tab_view.set_selected_page(&entry.tab);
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
        let dirty = Rc::new(Cell::new(false));
        let tab = self.page_host.open_page_with_output::<InstancePage, _>(
            (
                self.shell.clone(),
                root_path,
                name,
                categories,
                Rc::clone(&dirty),
            ),
            sender.input_sender(),
            move |out| AppMsg::Instance {
                root: root.clone(),
                out,
            },
        );
        self.instance_tabs
            .borrow_mut()
            .insert(key, InstanceTab { tab, dirty });
    }

    /// 处理实例设置页的改名 / 删除，同步标签索引。
    fn on_instance_out(&mut self, root: &str, out: InstanceOut) {
        match out {
            InstanceOut::Renamed { old, new } => {
                let old_key = (root.to_string(), old.clone());
                let new_key = (root.to_string(), new.clone());
                let mut tabs = self.instance_tabs.borrow_mut();
                let previous = tabs.remove(&old_key).and_then(|entry| {
                    let tab = entry.tab.clone();
                    tabs.insert(new_key, entry)
                        .filter(|previous| previous.tab != tab)
                });
                drop(tabs);
                if let Some(previous) = previous {
                    previous.dirty.set(false);
                    self.tab_view.close_page(&previous.tab);
                }

                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .borrow()
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root && instance == &old)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let old_content_key = (root.to_string(), old.clone(), kind);
                    let Some(entry) = self.content_tabs.borrow_mut().remove(&old_content_key)
                    else {
                        continue;
                    };
                    self.page_host.send::<ContentDownloadPage>(
                        &entry.tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: new.clone(),
                        }),
                    );
                    let new_content_key = (root.to_string(), new.clone(), kind);
                    let previous = self
                        .content_tabs
                        .borrow_mut()
                        .insert(new_content_key, entry);
                    if let Some(previous) = previous {
                        previous.pending_dirty.set(false);
                        self.tab_view.close_page(&previous.tab);
                    }
                }
            }
            InstanceOut::Deleted { name } => {
                let key = (root.to_string(), name.clone());
                // close_page 会同步触发 close-page 回调，回调里要再借用这两个表，
                // 所以必须先释放借用的 guard 再关标签。
                let entry = self.instance_tabs.borrow_mut().remove(&key);
                if let Some(entry) = entry {
                    entry.dirty.set(false);
                    self.tab_view.close_page(&entry.tab);
                }
                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .borrow()
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root && instance == &name)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let key = (root.to_string(), name.clone(), kind);
                    let entry = self.content_tabs.borrow_mut().remove(&key);
                    if let Some(entry) = entry {
                        entry.pending_dirty.set(false);
                        self.tab_view.close_page(&entry.tab);
                    }
                }
            }
            InstanceOut::DownloadContent {
                reference,
                kind,
                game_version,
                loader,
            } => {
                let key = (root.to_string(), reference.name.clone(), kind);
                let existing = self
                    .content_tabs
                    .borrow()
                    .get(&key)
                    .map(|entry| entry.tab.clone());
                if let Some(tab) = existing {
                    self.page_host.send::<ContentDownloadPage>(
                        &tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: reference.name,
                        }),
                    );
                    self.tab_view.set_selected_page(&tab);
                } else {
                    let mode = self.config.read().download.content_download_mode;
                    let pending_dirty = Rc::new(Cell::new(false));
                    let page = self.page_host.open_page::<ContentDownloadPage>((
                        self.shell.clone(),
                        self.window.clone(),
                        ContentDownloadArgs {
                            reference,
                            kind,
                            game_version,
                            loader,
                            mode,
                            pending_dirty: Rc::clone(&pending_dirty),
                        },
                    ));
                    self.content_tabs.borrow_mut().insert(
                        key,
                        ContentTab {
                            tab: page,
                            pending_dirty,
                        },
                    );
                }
            }
        }
        if let Some(home) = self.homes.iter().find(|home| home.name == root) {
            let _ = home.page.controller.sender().send(HomeMsg::Reload);
        }
    }

    /// 配置里的 root 有增减：给新 root 补建主页，再把菜单交给标题栏。
    ///
    /// 只在新增时建页面——同名的 root 改路径不重建（页面已经按旧路径挂了 watcher），
    /// 删除 root 也不销毁页面，已经打开的标签保留。
    fn sync_roots(&mut self, roots: Vec<(String, PathBuf)>, sender: &ComponentSender<Self>) {
        for (name, path) in &roots {
            if self.homes.iter().any(|home| &home.name == name) {
                continue;
            }
            let tab_title = TabTitle::default();
            let controller = HomePage::builder()
                .launch((
                    self.shell.clone(),
                    path.clone(),
                    self.window.clone(),
                    tab_title.clone(),
                ))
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
                    tab_title,
                },
            });
        }
        let _ = self.header.sender().send(HeaderMsg::SetRoots(roots));
    }

    fn sync_header_homes(&self) {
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
    let action_sender = sender.clone();
    action.connect_activate(move |_, _| action_sender.input(AppMsg::OpenPreferences));
    app.add_action(&action);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);

    let action = gtk::gio::SimpleAction::new("about", None);
    let action_sender = sender.clone();
    action.connect_activate(move |_, _| action_sender.input(AppMsg::About));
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
