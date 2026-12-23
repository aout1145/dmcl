//! 首选项：GNOME 设置式的左右分栏。
//!
//! 左侧是分类列表，右侧显示当前分类；页面嵌在标签页里，没有自己的窗口标题栏，所以
//! 分栏保持常驻、不做折叠。各分类页常驻在组件模型里，切换分类只改变当前显示页。

mod account;
mod appearance;
mod category;
mod directory;
mod download;
mod java;

use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::app::page_host::TabTitle;
use crate::gui::gtk4::app::{PageToast, Shell, UpdateStore, config_store};

use super::common::JavaProbeCache;
use super::game::{GameOptionsInit, GameOptionsMsg, GameOptionsPage, GlobalGameOptionsTarget};
use account::AccountMsg;
pub(crate) use account::AccountPage;
use appearance::{AppearanceMsg, AppearancePage};
pub(crate) use appearance::{CSS as APPEARANCE_CSS, apply_accent, apply_font_scale, apply_theme};
use category::{LauncherMsg, LauncherPage};
use directory::DirectoryMsg;
pub(crate) use directory::DirectoryPage;
use download::{DownloadMsg, DownloadPage, DownloadPageInit};
use java::{JavaMsg, JavaPage, JavaPageInit};

/// 首选项页收到的消息。
#[derive(Debug)]
pub(crate) enum PreferencesMsg {
    /// 共享配置改过了，交给各分类重新读取。
    ConfigChanged,
    /// 侧栏选中了某个分类。
    Category(Category),
}

/// 首选项右侧的分类；与侧栏行顺序一致。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    Directory,
    Account,
    Game,
    Java,
    Appearance,
    Download,
    Launcher,
}

impl Category {
    /// 右侧 `gtk::Stack` 的页面名。
    fn stack_name(self) -> &'static str {
        match self {
            Self::Directory => "directory",
            Self::Account => "account",
            Self::Game => "game",
            Self::Java => "java",
            Self::Appearance => "appearance",
            Self::Download => "download",
            Self::Launcher => "launcher",
        }
    }
}

pub(crate) struct PreferencesPage {
    category: Category,
    /// 「Minecraft 目录」分类；控制器同时负责保活子组件。
    directory: Controller<DirectoryPage>,
    /// 「账户」分类。
    account: Controller<AccountPage>,
    /// 「Java 管理」分类。
    java: Controller<JavaPage>,
    /// 「全局游戏选项」分类。
    game: Controller<GameOptionsPage>,
    /// 「外观」分类。
    appearance: Controller<AppearancePage>,
    /// 「下载」分类。
    download: Controller<DownloadPage>,
    /// 「启动器」分类。
    launcher: Controller<LauncherPage>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for PreferencesPage {
    type Init = (Rc<Shell>, Rc<UpdateStore>, TabTitle);
    type Input = PreferencesMsg;
    type Output = ();

    view! {
        adw::NavigationSplitView {
            set_min_sidebar_width: 200.0,
            set_max_sidebar_width: 260.0,

            #[wrap(Some)]
            set_sidebar = &adw::NavigationPage {
                set_title: "首选项",

                #[wrap(Some)]
                set_child = &gtk::ScrolledWindow {
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_vexpand: true,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 2,
                        set_hexpand: true,

                        #[name(minecraft_list)]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            set_selection_mode: gtk::SelectionMode::Single,

                            connect_row_selected[sender] => move |_, row| {
                                let Some(row) = row else {
                                    return;
                                };
                                let category = match row.index() {
                                    0 => Category::Directory,
                                    1 => Category::Account,
                                    _ => return,
                                };
                                sender.input(PreferencesMsg::Category(category));
                            },

                            append = &adw::ActionRow {
                                set_title: "Minecraft 目录",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("folder-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "账户",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("avatar-default-symbolic"),
                                },
                            },
                        },

                        gtk::Separator {
                            set_margin_start: 12,
                            set_margin_end: 12,
                        },

                        #[name(game_list)]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            set_selection_mode: gtk::SelectionMode::Single,

                            connect_row_selected[sender] => move |_, row| {
                                let Some(row) = row else {
                                    return;
                                };
                                let category = match row.index() {
                                    0 => Category::Game,
                                    1 => Category::Java,
                                    _ => return,
                                };
                                sender.input(PreferencesMsg::Category(category));
                            },

                            append = &adw::ActionRow {
                                set_title: "全局游戏选项",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("applications-games-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "Java 管理",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("application-x-executable-symbolic"),
                                },
                            },
                        },

                        gtk::Separator {
                            set_margin_start: 12,
                            set_margin_end: 12,
                        },

                        #[name(download_list)]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            set_selection_mode: gtk::SelectionMode::Single,

                            connect_row_selected[sender] => move |_, row| {
                                let Some(row) = row else {
                                    return;
                                };
                                let category = match row.index() {
                                    0 => Category::Appearance,
                                    1 => Category::Download,
                                    2 => Category::Launcher,
                                    _ => return,
                                };
                                sender.input(PreferencesMsg::Category(category));
                            },

                            append = &adw::ActionRow {
                                set_title: "外观",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("applications-graphics-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "下载",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("folder-download-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "启动器",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("software-update-available-symbolic"),
                                },
                            },
                        },
                    },
                },
            },

            #[wrap(Some)]
            set_content = &adw::NavigationPage {
                set_title: "首选项",

                #[wrap(Some)]
                set_child = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    gtk::Stack {
                        set_vexpand: true,
                        add_named: (model.directory.widget(), Some("directory")),
                        add_named: (model.account.widget(), Some("account")),
                        add_named: (model.java.widget(), Some("java")),
                        add_named: (model.game.widget(), Some("game")),
                        add_named: (model.appearance.widget(), Some("appearance")),
                        add_named: (model.download.widget(), Some("download")),
                        add_named: (model.launcher.widget(), Some("launcher")),
                        #[watch]
                        set_visible_child_name: model.category.stack_name(),
                    },
                },
            },
        }
    }

    fn init(
        (shell, update_store, tab): Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        tab.set_icon_name("preferences-system-symbolic");
        // Java 管理页和游戏设置页共用探测结果，切换分类不会重复执行 Java。
        let config = config_store::store().config();
        let probe_cache = Rc::new(JavaProbeCache::new());
        let directory = DirectoryPage::builder().launch(shell.clone()).detach();
        let account = AccountPage::builder().launch(shell.clone()).detach();
        let java = JavaPage::builder()
            .launch(JavaPageInit {
                shell: shell.clone(),
                cache: Rc::clone(&probe_cache),
            })
            .detach();
        let target = Rc::new(GlobalGameOptionsTarget::new(
            shell.clone(),
            PageToast::new(&root_widget),
            config.clone(),
        ));
        let game = GameOptionsPage::builder()
            .launch(GameOptionsInit {
                target,
                config,
                cache: Rc::clone(&probe_cache),
                allow_inherit: false,
                required_java_major: None,
            })
            .detach();
        let appearance = AppearancePage::builder().launch(shell.clone()).detach();
        let launcher = LauncherPage::builder()
            .launch((shell.clone(), update_store))
            .detach();
        let download = DownloadPage::builder()
            .launch(DownloadPageInit {
                shell,
                cache: probe_cache,
            })
            .detach();

        let model = Self {
            category: Category::Directory,
            directory,
            account,
            java,
            game,
            appearance,
            download,
            launcher,
        };
        let widgets = view_output!();

        // 默认停在「Minecraft 目录」；一次性设置初始选中项。
        if let Some(row) = widgets.minecraft_list.row_at_index(0) {
            widgets.minecraft_list.select_row(Some(&row));
        }

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, _sender: ComponentSender<Self>) {
        match message {
            PreferencesMsg::ConfigChanged => {
                let _ = self.directory.sender().send(DirectoryMsg::ConfigChanged);
                let _ = self.account.sender().send(AccountMsg::ConfigChanged);
                let _ = self.java.sender().send(JavaMsg::ConfigChanged);
                let _ = self.game.sender().send(GameOptionsMsg::Reload);
                let _ = self.appearance.sender().send(AppearanceMsg::ConfigChanged);
                let _ = self.download.sender().send(DownloadMsg::ConfigChanged);
                let _ = self.launcher.sender().send(LauncherMsg::ConfigChanged);
            }
            PreferencesMsg::Category(category) => self.category = category,
        }
    }

    /// `GtkListBox` 的选中行没有 `view!` 属性；按当前分类比较后幂等同步三个列表。
    fn post_view() {
        sync_list_selection(
            &widgets.minecraft_list,
            match model.category {
                Category::Directory => Some(0),
                Category::Account => Some(1),
                _ => None,
            },
        );
        sync_list_selection(
            &widgets.game_list,
            match model.category {
                Category::Game => Some(0),
                Category::Java => Some(1),
                _ => None,
            },
        );
        sync_list_selection(
            &widgets.download_list,
            match model.category {
                Category::Appearance => Some(0),
                Category::Download => Some(1),
                Category::Launcher => Some(2),
                _ => None,
            },
        );
    }
}

fn sync_list_selection(list: &gtk::ListBox, desired: Option<i32>) {
    let current = list.selected_row().map(|row| row.index());
    if current == desired {
        return;
    }
    match desired {
        Some(index) => {
            if let Some(row) = list.row_at_index(index) {
                list.select_row(Some(&row));
            }
        }
        None => list.unselect_all(),
    }
}

#[cfg(test)]
mod tests {
    use super::Category;

    #[test]
    fn stack_names_are_unique() {
        let mut names: Vec<&str> = [
            Category::Directory,
            Category::Account,
            Category::Game,
            Category::Java,
            Category::Appearance,
            Category::Download,
            Category::Launcher,
        ]
        .into_iter()
        .map(Category::stack_name)
        .collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 7);
    }
}
