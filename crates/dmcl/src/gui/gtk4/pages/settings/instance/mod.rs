//! 单个实例的设置页：左侧分两组分类，右侧按分类显示实例信息或游戏设置。
//!
//! 「实例」分类编辑图标、名称、分类、加载器并删除实例；「启动」复用全局游戏设置
//! 表单；「补丁」管理补丁的启用与顺序；「模组」「资源包」「光影包」用通用内容页列出
//! 游戏目录里的对应内容。页面是关闭即销毁的一次性标签页；实例文件的变化不走全局配置
//! 仓库，各子页面自己写盘。同一实例由根组件按 `(root, 实例名)` 去重，这个模块只负责
//! 页面本身。

mod content;
mod files;
mod general;
mod loaders;
mod patches;

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use dmcl_content::{ContentType, Loader};
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version, resolve_version};

use crate::config::ConfigError;
use crate::gui::gtk4::app::config_warning::{backup_and_writeback_summary, warning_message};
use crate::gui::gtk4::app::page_host::{Page, PageInit, TabTitle};
use crate::gui::gtk4::app::{PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::JavaProbeCache;

use super::game::{GameOptionsInit, GameOptionsMsg, GameOptionsPage, InstanceGameOptionsTarget};
pub(crate) use content::effective_game_dir;
use content::{ContentInit, ContentMsg, ContentOut, ContentPage, ContentSpec};
use general::{GeneralInit, GeneralMsg, GeneralOut, GeneralPage};
use patches::{PatchesInit, PatchesMsg, PatchesOut, PatchesPage};

/// 实例设置页发给根组件的动作。
#[derive(Debug)]
pub(crate) enum InstanceOut {
    /// 实例目录已经改名，根组件要同步标签索引。
    Renamed { old: String, new: String },
    /// 实例目录已经删除，根组件要关掉这个标签。
    Deleted { name: String },
    /// 打开某类内容的下载页。
    DownloadContent {
        instance: String,
        install_dir: PathBuf,
        kind: ContentType,
        game_version: Option<String>,
        loader: Option<Loader>,
    },
}

/// 实例设置页收到的消息。
#[derive(Debug)]
pub(crate) enum InstanceMsg {
    /// 全局配置改过了：让表单重新读取实例覆盖。
    ConfigChanged,
    /// 左侧分类被点击。
    SelectCategory(Category),
    /// 用户确认放弃未应用改动后切换分类。
    DiscardAndNavigate(Category),
    /// 「实例」分类的动作。
    General(GeneralOut),
    /// 「补丁」分类的动作。
    Patches(PatchesOut),
    /// 打开某类内容的下载页。
    DownloadContent {
        game_dir: PathBuf,
        kind: ContentType,
    },
}

/// 实例设置页左侧的分类。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Category {
    General,
    Game,
    Patches,
    Mods,
    ResourcePacks,
    ShaderPacks,
}

impl Category {
    fn stack_name(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Game => "game",
            Self::Patches => "patches",
            Self::Mods => "mods",
            Self::ResourcePacks => "resource-packs",
            Self::ShaderPacks => "shader-packs",
        }
    }
}

pub(crate) struct InstancePage {
    tab: TabTitle,
    root_path: PathBuf,
    name: String,
    target: Rc<InstanceGameOptionsTarget>,
    general: Controller<GeneralPage>,
    game: Controller<GameOptionsPage>,
    patches: Controller<PatchesPage>,
    mods: Controller<ContentPage>,
    resource_packs: Controller<ContentPage>,
    shader_packs: Controller<ContentPage>,
    instance_list: gtk::ListBox,
    tools_list: gtk::ListBox,
    content_stack: gtk::Stack,
    current_page: Category,
    general_dirty: bool,
    patches_dirty: bool,
    /// 共享给根组件：关闭标签时用来判断是否需要确认。
    dirty_flag: Rc<Cell<bool>>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for InstancePage {
    type Init = PageInit<(Rc<Shell>, PathBuf, String, Vec<String>, Rc<Cell<bool>>)>;
    type Input = InstanceMsg;
    type Output = InstanceOut;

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

                            append = &adw::ActionRow {
                                set_title: "补丁",
                                set_activatable: true,
                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("emblem-system-symbolic"),
                                },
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

                    #[name(content_stack)]
                    gtk::Stack {
                        set_vexpand: true,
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
            args: (shell, root_path, name, categories, dirty_flag),
        } = init;
        let config = config_store::store().config();
        let cache = Rc::new(JavaProbeCache::new());
        let page_toast = PageToast::new(&root_widget);
        // 实例设置页异步读取实例配置：发现可恢复问题会先备份并写回，完成后让子页面重新读取。
        {
            let snapshot = config.read().clone();
            let repair_root = root_path.clone();
            let repair_name = name.clone();
            let repair_shell = Rc::clone(&shell);
            let repair_toast = page_toast.clone();
            let repair_sender = sender.clone();
            relm4::spawn_local(async move {
                let loaded = snapshot.load_instance(&repair_root, &repair_name).await;
                let Some(error) = loaded.error else {
                    return;
                };
                let repaired = error.write_back.as_ref().is_some_and(Result::is_ok);
                if let Some(text) = recovery_notice(&error) {
                    repair_shell.page_toast(&repair_toast, &text);
                }
                if repaired {
                    repair_sender.input(InstanceMsg::ConfigChanged);
                }
            });
        }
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
        let game_widget = game.widget().clone();
        game_widget.set_vexpand(true);

        let general = GeneralPage::builder()
            .launch(GeneralInit {
                shell: Rc::clone(&shell),
                page_toast: page_toast.clone(),
                root_path: root_path.clone(),
                name: name.clone(),
                categories,
            })
            .forward(sender.input_sender(), InstanceMsg::General);
        let general_widget = general.widget().clone();
        general_widget.set_vexpand(true);

        let patches = PatchesPage::builder()
            .launch(PatchesInit {
                shell: Rc::clone(&shell),
                page_toast: page_toast.clone(),
                root_path: root_path.clone(),
                name: name.clone(),
            })
            .forward(sender.input_sender(), InstanceMsg::Patches);
        let patches_widget = patches.widget().clone();
        patches_widget.set_vexpand(true);

        let content_root = root_path.clone();
        let content_name = name.clone();
        let content_sender = sender.input_sender().clone();
        let content_shell = Rc::clone(&shell);
        let content_toast = page_toast;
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
                    ContentOut::Download { game_dir, kind } => {
                        InstanceMsg::DownloadContent { game_dir, kind }
                    }
                });
            page.widget().set_vexpand(true);
            page
        };
        let mods = content_page(ContentSpec {
            kind: ContentType::Mod,
            title: "已安装的模组",
            empty_title: "没有安装模组",
            empty_description: "把模组文件放进 mods 目录后会自动显示在这里。",
            extensions: &["jar"],
            directories: false,
        });
        let resource_packs = content_page(ContentSpec {
            kind: ContentType::ResourcePack,
            title: "已安装的资源包",
            empty_title: "没有安装资源包",
            empty_description: "把资源包文件或目录放进 resourcepacks 目录后会自动显示在这里。",
            extensions: &["zip"],
            directories: true,
        });
        let shader_packs = content_page(ContentSpec {
            kind: ContentType::ShaderPack,
            title: "已安装的光影包",
            empty_title: "没有安装光影包",
            empty_description: "把光影包文件或目录放进 shaderpacks 目录后会自动显示在这里。",
            extensions: &["zip"],
            directories: true,
        });

        tab.set_title(&instance_tab_title(&name));

        // 版本 JSON 可能带 `inheritsFrom`，用和启动流程相同的解析结果取 Java 要求。
        let version = VersionRef::new(root_path.clone(), name.clone());
        let game_sender = game.sender().clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        relm4::spawn(async move {
            let required = resolve_version(&version)
                .await
                .ok()
                .map(|resolved| resolved.json.required_java_major());
            let _ = tx.send(required);
        });
        relm4::spawn_local(async move {
            if let Ok(required) = rx.await {
                let _ = game_sender.send(GameOptionsMsg::RequiredJavaMajor(required));
            }
        });

        let widgets = view_output!();
        widgets
            .content_stack
            .add_named(general.widget(), Some("general"));
        widgets.content_stack.add_named(game.widget(), Some("game"));
        widgets
            .content_stack
            .add_named(patches.widget(), Some("patches"));
        widgets.content_stack.add_named(mods.widget(), Some("mods"));
        widgets
            .content_stack
            .add_named(resource_packs.widget(), Some("resource-packs"));
        widgets
            .content_stack
            .add_named(shader_packs.widget(), Some("shader-packs"));
        {
            let sender = sender.clone();
            widgets.instance_list.connect_row_activated(move |_, row| {
                let category = match row.index() {
                    0 => Category::General,
                    1 => Category::Game,
                    2 => Category::Patches,
                    _ => return,
                };
                sender.input(InstanceMsg::SelectCategory(category));
            });
        }
        {
            widgets.tools_list.connect_row_activated(move |_, row| {
                let category = match row.index() {
                    0 => Category::Mods,
                    1 => Category::ResourcePacks,
                    2 => Category::ShaderPacks,
                    _ => return,
                };
                sender.input(InstanceMsg::SelectCategory(category));
            });
        }
        let mut model = Self {
            tab,
            root_path,
            name,
            target,
            general,
            game,
            patches,
            mods,
            resource_packs,
            shader_packs,
            instance_list: widgets.instance_list.clone(),
            tools_list: widgets.tools_list.clone(),
            content_stack: widgets.content_stack.clone(),
            current_page: Category::General,
            general_dirty: false,
            patches_dirty: false,
            dirty_flag,
        };
        model.show_category(Category::General);
        model.sync_dirty();

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            InstanceMsg::ConfigChanged => {
                let _ = self.game.sender().send(GameOptionsMsg::Reload);
                for page in [&self.mods, &self.resource_packs, &self.shader_packs] {
                    let _ = page.sender().send(ContentMsg::Reload);
                }
            }
            InstanceMsg::SelectCategory(target) => self.request_category(target, &sender),
            InstanceMsg::DiscardAndNavigate(target) => self.discard_and_navigate(target),
            InstanceMsg::General(out) => match out {
                GeneralOut::Dirty(dirty) => {
                    self.general_dirty = dirty;
                    self.sync_dirty();
                }
                GeneralOut::Busy(busy) => {
                    let _ = self.patches.sender().send(PatchesMsg::SetLocked(busy));
                    if !busy && self.current_page == Category::Patches {
                        let _ = self.patches.sender().send(PatchesMsg::Reload);
                    }
                }
                GeneralOut::Renamed { old, new } => {
                    self.target.rename(&new);
                    self.name = new.clone();
                    self.tab.set_title(&instance_tab_title(&new));
                    for page in [&self.mods, &self.resource_packs, &self.shader_packs] {
                        let _ = page.sender().send(ContentMsg::Renamed(new.clone()));
                    }
                    let _ = self.patches.sender().send(PatchesMsg::Renamed(new.clone()));
                    let _ = sender.output(InstanceOut::Renamed { old, new });
                }
                GeneralOut::Deleted { name } => {
                    let _ = sender.output(InstanceOut::Deleted { name });
                }
            },
            InstanceMsg::Patches(out) => match out {
                PatchesOut::Dirty(dirty) => {
                    self.patches_dirty = dirty;
                    self.sync_dirty();
                }
                PatchesOut::Busy(busy) => {
                    let _ = self.general.sender().send(GeneralMsg::SetLocked(busy));
                }
            },
            InstanceMsg::DownloadContent { game_dir, kind } => {
                let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
                let self_name = self.name.clone();
                let sender = sender.clone();
                relm4::spawn(async move {
                    let detected = detect_version(&reference).await.ok();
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
                    let _ = sender.output(InstanceOut::DownloadContent {
                        instance: self_name.clone(),
                        install_dir: game_dir.join(kind.dir()),
                        kind,
                        game_version,
                        loader,
                    });
                });
            }
        }
    }
}

impl InstancePage {
    fn sync_dirty(&self) {
        self.dirty_flag
            .set(self.general_dirty || self.patches_dirty);
    }

    fn dirty_source(&self) -> Option<Category> {
        match self.current_page {
            Category::General if self.general_dirty => Some(Category::General),
            Category::Patches if self.patches_dirty => Some(Category::Patches),
            _ => None,
        }
    }

    fn show_category(&mut self, category: Category) {
        self.content_stack
            .set_visible_child_name(category.stack_name());
        let select = |list: &gtk::ListBox, index: i32| {
            if let Some(row) = list.row_at_index(index) {
                list.select_row(Some(&row));
            }
        };
        match category {
            Category::General => {
                self.tools_list.unselect_all();
                select(&self.instance_list, 0);
            }
            Category::Game => {
                self.tools_list.unselect_all();
                select(&self.instance_list, 1);
            }
            Category::Patches => {
                self.tools_list.unselect_all();
                select(&self.instance_list, 2);
            }
            Category::Mods => {
                self.instance_list.unselect_all();
                select(&self.tools_list, 0);
            }
            Category::ResourcePacks => {
                self.instance_list.unselect_all();
                select(&self.tools_list, 1);
            }
            Category::ShaderPacks => {
                self.instance_list.unselect_all();
                select(&self.tools_list, 2);
            }
        }
    }

    fn request_category(&mut self, target: Category, sender: &ComponentSender<Self>) {
        if target == self.current_page {
            self.show_category(target);
            return;
        }
        // 弹确认框期间先恢复原来的选中项，确认放弃后再切。
        let source = self.current_page;
        self.show_category(source);
        let Some(dirty) = self.dirty_source() else {
            self.navigate(target);
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let body = match dirty {
            Category::General => "加载器更改尚未应用，切换分类后会丢失。",
            Category::Patches => "补丁更改尚未应用，切换分类后会丢失。",
            _ => "未应用的更改会丢失。",
        };
        let dialog = adw::AlertDialog::new(Some("放弃未应用的更改？"), Some(body));
        dialog.add_response("cancel", "取消");
        dialog.add_response("discard", "放弃更改");
        dialog.set_response_appearance("discard", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let sender = sender.clone();
        dialog.connect_response(None, move |dialog, response| {
            if response == "discard" {
                let _ = sender
                    .input_sender()
                    .send(InstanceMsg::DiscardAndNavigate(target));
            }
            dialog.close();
        });
        dialog.present(Some(&window));
    }

    fn discard_and_navigate(&mut self, target: Category) {
        match self.current_page {
            Category::General => {
                let _ = self.general.sender().send(GeneralMsg::DiscardChanges);
                self.general_dirty = false;
            }
            Category::Patches => {
                let _ = self.patches.sender().send(PatchesMsg::DiscardChanges);
                self.patches_dirty = false;
            }
            _ => {}
        }
        self.sync_dirty();
        self.navigate(target);
    }

    fn navigate(&mut self, target: Category) {
        self.current_page = target;
        if target == Category::Patches {
            let _ = self.patches.sender().send(PatchesMsg::Reload);
        }
        self.show_category(target);
    }
}

impl Page for InstancePage {
    type Args = (Rc<Shell>, PathBuf, String, Vec<String>, Rc<Cell<bool>>);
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
