//! 单个实例的设置页：左侧分两组分类，右侧按分类显示实例信息或游戏设置。
//!
//! 「实例」分类编辑图标、名称、分类、调整（加载器与补丁）并删除实例；「启动」复用全局
//! 游戏设置表单；「模组」「资源包」「光影包」用通用内容页列出游戏目录里的对应内容。
//! 页面是关闭即销毁的一次性标签页；实例文件的变化不走全局配置仓库，各子页面自己写盘。
//! 同一实例由根组件按 `(root, 实例名)` 去重，这个模块只负责页面本身。

mod content;
mod files;
mod general;
mod loaders;
mod patches;

use std::path::PathBuf;
use std::rc::Rc;

use dmcl_content::{ContentType, Loader};
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version, resolve_version};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::ConfigError;
use crate::gui::gtk4::app::config_warning::{backup_and_writeback_summary, warning_message};
use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::JavaProbeCache;

use super::game::{GameOptionsInit, GameOptionsMsg, GameOptionsPage, InstanceGameOptionsTarget};
pub(crate) use content::effective_game_dir;
use content::{ContentInit, ContentMsg, ContentOut, ContentPage, ContentSpec};
use general::{GeneralInit, GeneralMsg, GeneralOut, GeneralPage};

/// 实例设置页发给根组件的动作。
#[derive(Debug)]
pub(crate) enum InstanceOut {
    /// 实例目录已经改名，根组件要同步标签索引。
    Renamed { old: String, new: String },
    /// 实例目录已经删除，根组件要关掉这个标签。
    Deleted { name: String },
    /// 未应用的补丁 / 加载器改动状态变化，根组件据此决定关闭标签时是否确认。
    Dirty { name: String, dirty: bool },
    /// 打开某类内容的下载页。
    DownloadContent {
        reference: VersionRef,
        kind: ContentType,
        game_version: Option<String>,
        loader: Option<Loader>,
    },
}

/// 实例设置页收到的消息。
#[derive(Debug)]
pub(crate) enum InstanceMsg {
    /// 页面初始化后启动配置检查与版本解析。
    Started,
    /// 全局配置改过了：让表单重新读取实例覆盖。
    ConfigChanged,
    /// 左侧分类被点击。
    SelectCategory(Category),
    /// 用户确认放弃未应用改动后切换分类。
    DiscardAndNavigate(Category),
    /// 「实例」分类的动作。
    General(GeneralOut),
    /// 打开某类内容的下载页。
    DownloadContent { kind: ContentType },
}

/// 实例设置页的后台命令结果。
#[derive(Debug)]
pub(crate) enum InstanceCmd {
    ConfigChecked {
        notice: Option<String>,
        repaired: bool,
    },
    RequiredJava(Option<u32>),
    ContentDetected {
        reference: VersionRef,
        kind: ContentType,
        game_version: Option<String>,
        loader: Option<Loader>,
    },
}

/// 实例设置页左侧的分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    General,
    Game,
    Mods,
    ResourcePacks,
    ShaderPacks,
}

impl Category {
    fn stack_name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Game => "game",
            Self::Mods => "mods",
            Self::ResourcePacks => "resource-packs",
            Self::ShaderPacks => "shader-packs",
        }
    }

    fn sidebar_indices(self) -> (Option<i32>, Option<i32>) {
        match self {
            Self::General => (Some(0), None),
            Self::Game => (Some(1), None),
            Self::Mods => (None, Some(0)),
            Self::ResourcePacks => (None, Some(1)),
            Self::ShaderPacks => (None, Some(2)),
        }
    }
}

pub(crate) struct InstancePage {
    tab: TabTitle,
    shell: Rc<Shell>,
    root_path: PathBuf,
    name: String,
    target: Rc<InstanceGameOptionsTarget>,
    general: Controller<GeneralPage>,
    game: Controller<GameOptionsPage>,
    mods: Controller<ContentPage>,
    resource_packs: Controller<ContentPage>,
    shader_packs: Controller<ContentPage>,
    page_toast: PageToast,
    current_page: Category,
    general_dirty: bool,
    started: bool,
}

#[relm4::component(pub(crate))]
impl Component for InstancePage {
    type Init = PageInit<(Rc<Shell>, PathBuf, String, Vec<String>)>;
    type Input = InstanceMsg;
    type Output = InstanceOut;
    type CommandOutput = InstanceCmd;

    view! {
        adw::NavigationSplitView {
            set_min_sidebar_width: 200.0,
            set_max_sidebar_width: 260.0,

            #[wrap(Some)]
            set_sidebar = &adw::NavigationPage {
                set_title: "实例设置",

                #[wrap(Some)]
                set_child = &gtk::ScrolledWindow {
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_vexpand: true,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 2,
                        set_hexpand: true,

                        #[name(instance_list)]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            set_selection_mode: gtk::SelectionMode::Single,

                            append = &adw::ActionRow {
                                set_title: "实例",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("package-x-generic-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "启动",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("media-playback-start-symbolic"),
                                },
                            },

                            connect_row_activated[sender] => move |_, row| {
                                let category = match row.index() {
                                    0 => Category::General,
                                    1 => Category::Game,
                                    _ => return,
                                };
                                sender.input(InstanceMsg::SelectCategory(category));
                            },
                        },

                        gtk::Separator {
                            set_margin_start: 12,
                            set_margin_end: 12,
                        },

                        #[name(tools_list)]
                        gtk::ListBox {
                            add_css_class: "navigation-sidebar",
                            set_selection_mode: gtk::SelectionMode::Single,

                            append = &adw::ActionRow {
                                set_title: "模组",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("application-x-addon-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "资源包",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("image-x-generic-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "光影包",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("applications-graphics-symbolic"),
                                },
                            },

                            append = &adw::ActionRow {
                                set_title: "存档",
                                set_subtitle: "尚未实现",
                                set_activatable: false,
                                set_sensitive: false,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("document-save-symbolic"),
                                },
                            },

                            connect_row_activated[sender] => move |_, row| {
                                let category = match row.index() {
                                    0 => Category::Mods,
                                    1 => Category::ResourcePacks,
                                    2 => Category::ShaderPacks,
                                    _ => return,
                                };
                                sender.input(InstanceMsg::SelectCategory(category));
                            },
                        },
                    },
                },
            },

            #[wrap(Some)]
            set_content = &adw::NavigationPage {
                set_title: "实例设置",

                #[wrap(Some)]
                set_child = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    #[local_ref]
                    content_stack -> gtk::Stack {
                        set_vexpand: true,
                        #[track = "model.current_page.stack_name() != content_stack.visible_child_name().as_deref().unwrap_or(\"\")"]
                        set_visible_child_name: model.current_page.stack_name(),
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PageInit {
            tab,
            args: (shell, root_path, name, categories),
        } = init;
        let config = config_store::store().config();
        let cache = Rc::new(JavaProbeCache::new());
        let page_toast = PageToast::new(&root_widget);
        let target = Rc::new(InstanceGameOptionsTarget::new(
            config.clone(),
            Rc::clone(&shell),
            page_toast.clone(),
            root_path.clone(),
            name.clone(),
        ));
        let game = GameOptionsPage::builder()
            .launch(GameOptionsInit {
                target: target.clone(),
                config,
                cache,
                allow_inherit: true,
                required_java_major: None,
            })
            .detach();
        game.widget().set_vexpand(true);

        let general = GeneralPage::builder()
            .launch(GeneralInit {
                shell: Rc::clone(&shell),
                page_toast: page_toast.clone(),
                root_path: root_path.clone(),
                name: name.clone(),
                categories,
            })
            .forward(sender.input_sender(), InstanceMsg::General);
        general.widget().set_vexpand(true);

        let content_root = root_path.clone();
        let content_name = name.clone();
        let content_sender = sender.input_sender().clone();
        let content_shell = Rc::clone(&shell);
        let content_toast = page_toast.clone();
        let content_page = move |spec: ContentSpec| {
            let page = ContentPage::builder()
                .launch(ContentInit {
                    root_path: content_root.clone(),
                    name: content_name.clone(),
                    spec,
                    shell: Rc::clone(&content_shell),
                    page_toast: content_toast.clone(),
                })
                .forward(&content_sender, move |out| match out {
                    ContentOut::Download { kind } => InstanceMsg::DownloadContent { kind },
                });
            page.widget().set_vexpand(true);
            page
        };
        let mods = content_page(ContentSpec {
            kind: ContentType::Mod,
            title: "已安装的模组",
            description: "管理实例已安装的模组。",
            empty_title: "没有安装模组",
        });
        let resource_packs = content_page(ContentSpec {
            kind: ContentType::ResourcePack,
            title: "已安装的资源包",
            description: "管理实例已安装的资源包。",
            empty_title: "没有安装资源包",
        });
        let shader_packs = content_page(ContentSpec {
            kind: ContentType::ShaderPack,
            title: "已安装的光影包",
            description: "管理实例已安装的光影包。",
            empty_title: "没有安装光影包",
        });

        tab.set_title(&instance_tab_title(&name));
        tab.set_icon_name("document-properties-symbolic");

        let model = Self {
            tab,
            shell,
            root_path,
            name,
            target,
            general,
            game,
            mods,
            resource_packs,
            shader_packs,
            page_toast,
            current_page: Category::General,
            general_dirty: false,
            started: false,
        };

        // 先把子页面挂进 Stack，再创建视图，避免初始化时设置一个尚不存在的子页名。
        let content_stack_value = gtk::Stack::new();
        content_stack_value.add_named(model.general.widget(), Some("general"));
        content_stack_value.add_named(model.game.widget(), Some("game"));
        content_stack_value.add_named(model.mods.widget(), Some("mods"));
        content_stack_value.add_named(model.resource_packs.widget(), Some("resource-packs"));
        content_stack_value.add_named(model.shader_packs.widget(), Some("shader-packs"));
        let content_stack = &content_stack_value;
        let widgets = view_output!();

        let input = sender.input_sender().clone();
        gtk::glib::idle_add_local_once(move || {
            let _ = input.send(InstanceMsg::Started);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            InstanceMsg::Started => {
                if self.started {
                    return;
                }
                self.started = true;
                self.start_initial_tasks(&sender);
            }
            InstanceMsg::ConfigChanged => self.notify_config_changed(),
            InstanceMsg::SelectCategory(target) => self.request_category(target, &sender),
            InstanceMsg::DiscardAndNavigate(target) => {
                let _ = self.general.sender().send(GeneralMsg::DiscardChanges);
                self.general_dirty = false;
                self.emit_dirty(&sender);
                self.navigate(target);
            }
            InstanceMsg::General(out) => match out {
                GeneralOut::Dirty(dirty) => {
                    self.general_dirty = dirty;
                    self.emit_dirty(&sender);
                }
                GeneralOut::Renamed { old, new } => {
                    self.target.rename(&new);
                    self.name = new.clone();
                    self.tab.set_title(&instance_tab_title(&new));
                    for page in [&self.mods, &self.resource_packs, &self.shader_packs] {
                        let _ = page.sender().send(ContentMsg::Renamed(new.clone()));
                    }
                    let _ = sender.output(InstanceOut::Renamed { old, new });
                }
                GeneralOut::Deleted { name } => {
                    let _ = sender.output(InstanceOut::Deleted { name });
                }
            },
            InstanceMsg::DownloadContent { kind } => {
                let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
                let request = reference.clone();
                sender.oneshot_command(async move {
                    let detected = detect_version(&request).await.ok();
                    let game_version = detected
                        .as_ref()
                        .and_then(|version| version.minecraft.clone());
                    let loader = if kind == ContentType::Mod {
                        detected.as_ref().and_then(|version| {
                            version.loaders.iter().find_map(|loader| match loader.kind {
                                DetectedLoaderKind::Fabric => Some(Loader::Fabric),
                                DetectedLoaderKind::Forge => Some(Loader::Forge),
                                DetectedLoaderKind::NeoForge => Some(Loader::NeoForge),
                                DetectedLoaderKind::OptiFine => None,
                            })
                        })
                    } else {
                        None
                    };
                    InstanceCmd::ContentDetected {
                        reference,
                        kind,
                        game_version,
                        loader,
                    }
                });
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            InstanceCmd::ConfigChecked { notice, repaired } => {
                if let Some(text) = notice {
                    self.shell.page_toast(&self.page_toast, &text);
                }
                if repaired {
                    self.notify_config_changed();
                }
            }
            InstanceCmd::RequiredJava(required) => {
                let _ = self
                    .game
                    .sender()
                    .send(GameOptionsMsg::RequiredJavaMajor(required));
            }
            InstanceCmd::ContentDetected {
                reference,
                kind,
                game_version,
                loader,
            } => {
                if reference.root != self.root_path || reference.name != self.name {
                    return;
                }
                let _ = sender.output(InstanceOut::DownloadContent {
                    reference,
                    kind,
                    game_version,
                    loader,
                });
            }
        }
    }

    fn post_view() {
        // ListBox 的选中行是控件侧状态，view! 无法用模型属性直接表达；这里按当前分类
        // 比较后幂等同步。
        let (instance_index, tools_index) = model.current_page.sidebar_indices();
        sync_list_selection(&widgets.instance_list, instance_index);
        sync_list_selection(&widgets.tools_list, tools_index);
    }
}

impl InstancePage {
    fn notify_config_changed(&self) {
        let _ = self.game.sender().send(GameOptionsMsg::Reload);
        for page in [&self.mods, &self.resource_packs, &self.shader_packs] {
            let _ = page.sender().send(ContentMsg::Reload);
        }
    }

    fn start_initial_tasks(&mut self, sender: &ComponentSender<Self>) {
        let snapshot = config_store::store().config().read().clone();
        let repair_root = self.root_path.clone();
        let repair_name = self.name.clone();
        sender.oneshot_command(async move {
            let loaded = snapshot.load_instance(&repair_root, &repair_name).await;
            let (notice, repaired) = match loaded.error {
                Some(error) => {
                    let repaired = error.write_back.as_ref().is_some_and(Result::is_ok);
                    (recovery_notice(&error), repaired)
                }
                None => (None, false),
            };
            InstanceCmd::ConfigChecked { notice, repaired }
        });

        let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
        sender.oneshot_command(async move {
            let required = resolve_version(&reference)
                .await
                .ok()
                .map(|resolved| resolved.json.required_java_major());
            InstanceCmd::RequiredJava(required)
        });
    }

    fn emit_dirty(&self, sender: &ComponentSender<Self>) {
        let _ = sender.output(InstanceOut::Dirty {
            name: self.name.clone(),
            dirty: self.general_dirty,
        });
    }

    fn request_category(&mut self, target: Category, sender: &ComponentSender<Self>) {
        if target == self.current_page {
            return;
        }
        if !self.general_dirty {
            self.navigate(target);
            return;
        }
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let dialog = adw::AlertDialog::new(
            Some("放弃未应用的更改？"),
            Some("调整更改尚未应用，切换分类后会丢失。"),
        );
        dialog.add_response("cancel", "取消");
        dialog.add_response("discard", "放弃更改");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |dialog, response| {
            if response == "discard" {
                let _ = input.send(InstanceMsg::DiscardAndNavigate(target));
            }
            dialog.close();
        });
        dialog.present(Some(&window));
    }

    fn navigate(&mut self, target: Category) {
        self.current_page = target;
    }
}

impl Page for InstancePage {
    type Args = (Rc<Shell>, PathBuf, String, Vec<String>);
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
            } else {
                list.unselect_all();
            }
        }
        None => list.unselect_all(),
    }
}

fn instance_tab_title(name: &str) -> String {
    format!("实例设置 · {name}")
}

fn recovery_notice(error: &ConfigError) -> Option<String> {
    let first = error.warnings.first()?;
    let repaired = error.write_back.as_ref().is_some_and(Result::is_ok);
    let mut text = if repaired {
        format!("实例配置已修复 {} 处问题", error.warnings.len())
    } else {
        format!("{}（{}）", warning_message(first), first.reason)
    };
    if let Some(summary) = backup_and_writeback_summary(error) {
        text.push('；');
        text.push_str(&summary);
    }
    Some(text)
}
