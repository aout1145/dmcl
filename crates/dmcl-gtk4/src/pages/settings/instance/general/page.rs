//! 「实例」分类的组件视图、初始化与消息分发。

use std::sync::Arc;

use dmcl_mcmeta::layout::version_dir;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use super::{
    AdjustSupport, GeneralCmd, GeneralInit, GeneralMsg, GeneralOut, GeneralPage, IconMode,
    ModpackUpdateState,
};
use crate::app::config_store;
use crate::pages::download::common::loader_select::LoaderSelector;
use crate::pages::settings::instance::loaders::{
    LoaderSupport, PatchSupport, loader_support, read_patch_support,
};
use crate::pages::settings::instance::patches::PatchEditor;
use crate::widgets::category_picker::{CategoryPicker, CategoryPickerInit, CategoryPickerOut};
use crate::widgets::instance_icon::{IconKind, choose_icon_file};
use dmcl_config::read_instance_category_sync;
use dmcl_modpack::read_metadata;
#[relm4::component(pub(crate))]
impl Component for GeneralPage {
    type Init = GeneralInit;
    type Input = GeneralMsg;
    type Output = GeneralOut;
    type CommandOutput = GeneralCmd;

    view! {
        adw::PreferencesPage {
            adw::PreferencesGroup {
                set_title: "实例",
                set_description: Some("管理实例的图标、名称与分类。"),

                adw::ActionRow {
                    set_title: "名称",
                    set_activatable: false,
                    // 实例名由用户输入，不能按 Pango 标记解析。
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: &model.name,
                    add_suffix = &gtk::Button {
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        set_tooltip_text: Some("重命名实例"),
                        set_icon_name: "document-edit-symbolic",
                        #[watch]
                        set_sensitive: !model.is_busy(),
                        connect_clicked => GeneralMsg::RenameRequested,
                    },
                },

                adw::ActionRow {
                    set_title: "图标",
                    set_subtitle: "自动按版本与加载器选择",

                    add_suffix = &gtk::MenuButton {
                        add_css_class: "flat",
                        set_valign: gtk::Align::Center,
                        set_tooltip_text: Some("更换实例图标"),
                        #[watch]
                        set_sensitive: !model.is_busy(),

                        #[wrap(Some)]
                        set_child = &gtk::Box {
                            set_size_request: (40, 40),
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,

                            adw::Clamp {
                                set_maximum_size: 40,
                                set_tightening_threshold: 40,

                                gtk::Picture {
                                    set_content_fit: gtk::ContentFit::Contain,
                                    set_can_shrink: true,
                                    #[watch]
                                    set_paintable: model.texture.as_ref(),
                                },
                            },
                        },

                        #[wrap(Some)]
                        set_popover = &gtk::Popover {
                            set_autohide: true,

                            #[wrap(Some)]
                            set_child = &gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 4,
                                set_margin_all: 6,

                                gtk::Button {
                                    add_css_class: "flat",
                                    set_label: "自动",
                                    connect_clicked => GeneralMsg::PickAutoIcon,
                                },
                                gtk::Button {
                                    add_css_class: "flat",
                                    set_label: "自定义…",
                                    connect_clicked[sender] => move |_| {
                                        let input = sender.input_sender().clone();
                                        choose_icon_file(move |path| {
                                            let _ = input.send(GeneralMsg::IconPicked(path));
                                        });
                                    },
                                },
                            },
                        },
                    },
                },

                #[local_ref]
                category_widget -> adw::ExpanderRow {
                    #[watch]
                    set_sensitive: !model.is_busy(),
                },
            },

            adw::PreferencesGroup {
                set_title: "整合包",
                set_description: Some("查看整合包来源与升级整合包。"),
                #[watch]
                set_visible: model.modpack_group_visible(),
                #[watch]
                set_sensitive: !model.is_busy(),

                adw::ActionRow {
                    set_use_markup: true,
                    #[watch]
                    set_title: &model.modpack_title_markup(),
                    #[watch]
                    set_subtitle: &model.modpack_version_subtitle(),
                    #[watch]
                    set_activatable: model.modpack_link_visible(),
                    connect_activated => GeneralMsg::OpenModpackPage,

                    add_prefix = &gtk::Box {
                        set_size_request: (32, 32),
                        set_halign: gtk::Align::Center,
                        set_valign: gtk::Align::Center,

                        adw::Clamp {
                            set_maximum_size: 32,
                            set_tightening_threshold: 32,

                            gtk::Picture {
                                set_content_fit: gtk::ContentFit::Contain,
                                set_can_shrink: true,
                                #[watch]
                                set_paintable: model.modpack_texture(),
                            },
                        },
                    },

                    add_suffix = &gtk::Image {
                        set_icon_name: Some("adw-external-link-symbolic"),
                        set_valign: gtk::Align::Center,
                        add_css_class: "dim-label",
                        #[watch]
                        set_visible: model.modpack_link_visible(),
                    },
                },

                adw::ActionRow {
                    #[watch]
                    set_title: model.modpack_update_title(),
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: &model.modpack_update_subtitle(),

                    add_suffix = &adw::Spinner {
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.modpack_update_checking(),
                    },
                    add_suffix = &gtk::Button {
                        add_css_class: "suggested-action",
                        set_label: "升级",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.modpack_update_available(),
                        #[watch]
                        set_sensitive: !model.is_busy(),
                        connect_clicked => GeneralMsg::ModpackUpgradeRequested,
                    },
                    add_suffix = &gtk::Button {
                        add_css_class: "flat",
                        set_label: "重试",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.modpack_update_failed(),
                        connect_clicked => GeneralMsg::ModpackUpgradeRequested,
                    },
                    add_suffix = &gtk::Button {
                        set_label: "选择文件…",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_visible: model.modpack_update_local_action(),
                        #[watch]
                        set_sensitive: !model.is_busy(),
                        connect_clicked => GeneralMsg::ModpackUpgradeRequested,
                    },
                },
            },

            #[name(loader_group)]
            adw::PreferencesGroup {
                set_title: "调整",
                set_description: Some("添加、更换加载器以及补丁。"),
                #[watch]
                set_visible: model.loader_supported(),
                #[watch]
                set_sensitive: !model.is_busy(),

                adw::ActionRow {
                    set_title: "Minecraft 版本",
                    set_activatable: false,
                    // 版本 id 来自实例 JSON，按纯文本显示。
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: model.mc_version(),
                },

                #[name(patch_row)]
                adw::ActionRow {
                    set_title: "自定义补丁",
                    set_subtitle: "调整已有补丁顺序或添加自定义补丁",
                    set_use_markup: false,
                    set_activatable: true,
                    connect_activated => GeneralMsg::OpenPatches,

                    add_suffix = &gtk::Image {
                        set_icon_name: Some("go-next-symbolic"),
                        set_valign: gtk::Align::Center,
                        add_css_class: "dim-label",
                    },
                },

                #[name(apply_row)]
                adw::ActionRow {
                    set_title: "应用更改",
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: &model.adjust_hint(),
                    add_suffix = &gtk::Button {
                        set_label: "应用",
                        set_valign: gtk::Align::Center,
                        #[watch]
                        set_sensitive: model.can_apply_adjustments(),
                        connect_clicked => GeneralMsg::ApplyAdjustments,
                    },
                },
            },

            adw::PreferencesGroup {
                set_title: "调整",
                set_description: Some("添加、更换加载器以及补丁。"),
                #[watch]
                set_visible: !model.loader_supported(),

                adw::ActionRow {
                    set_title: "无法调整",
                    set_activatable: false,
                    set_use_markup: false,
                    #[watch]
                    set_subtitle: model.loader_reason(),
                },
            },

            adw::PreferencesGroup {
                set_title: "危险操作",
                set_description: Some("这些操作不可撤销，请谨慎操作。"),

                adw::ActionRow {
                    set_title: "删除实例",
                    set_subtitle: "删除实例目录及其所有文件，无法恢复。",
                    add_suffix = &gtk::Button {
                        set_label: "删除",
                        set_valign: gtk::Align::Center,
                        add_css_class: "destructive-action",
                        #[watch]
                        set_sensitive: !model.is_busy(),
                        connect_clicked => GeneralMsg::DeleteRequested,
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let GeneralInit {
            shell,
            page_toast,
            root_path,
            name,
            categories,
        } = init;
        let config = config_store::store().config();
        let category = read_instance_category_sync(&root_path, &name).unwrap_or_default();
        let modpack = match read_metadata(&root_path, &name) {
            Ok(metadata) => metadata,
            Err(err) => {
                eprintln!("无法读取整合包元数据：{err:#}");
                None
            }
        };
        let patch_support = read_patch_support(&root_path, &name);
        let support = match &patch_support {
            PatchSupport::Supported(state) => loader_support(state),
            PatchSupport::Unsupported(reason) => LoaderSupport::Unsupported(reason.clone()),
        };
        let supported = matches!(support, LoaderSupport::Supported { .. });
        let patch_editor = match &patch_support {
            PatchSupport::Supported(state) if supported => Some(PatchEditor::new(state)),
            _ => None,
        };

        let category_picker = CategoryPicker::builder()
            .launch(CategoryPickerInit {
                categories,
                category: category.clone(),
            })
            .forward(sender.input_sender(), |out| match out {
                CategoryPickerOut::Selected(category) => GeneralMsg::CategorySelected(category),
                CategoryPickerOut::Edited(category) => GeneralMsg::CategoryEdited(category),
            });

        let logo = version_dir(&root_path, &name).join("logo.png");
        let (icon_mode, texture) = if logo.is_file() {
            (
                IconMode::Custom,
                gdk::Texture::from_filename(&logo)
                    .ok()
                    .or_else(|| IconKind::Release.texture()),
            )
        } else {
            (IconMode::Auto, IconKind::Release.texture())
        };

        let source = config.read().download_source();
        let input = sender.input_sender().clone();
        let loaders = LoaderSelector::new(source, move |kind, item| {
            let _ = input.send(GeneralMsg::LoaderChanged { kind, item });
        });

        let mut model = GeneralPage {
            shell,
            config,
            page_toast,
            root_path,
            name,
            category,
            category_picker,
            category_flush: None,
            category_write_lock: Arc::new(tokio::sync::Mutex::new(())),
            icon_mode,
            auto_icon: IconKind::Release,
            texture,
            loaders,
            adjust_support: AdjustSupport::Unsupported {
                reason: String::new(),
            },
            patch_editor,
            patches_dialog: None,
            rename_dialog: None,
            busy: None,
            auto_icon_generation: 0,
            reported_dirty: false,
            modpack_update: match &modpack {
                Some(metadata) if metadata.origin.is_some() => ModpackUpdateState::Checking,
                _ => ModpackUpdateState::Local,
            },
            modpack_icon: None,
            modpack,
            pending_modpack: None,
            modpack_generation: 0,
        };
        model.apply_loader_support(support);
        model.sync_editor_loaders();

        let category_widget = model.category_picker.widget().clone();
        let widgets = view_output!();
        if supported {
            for row in model.loaders.widgets() {
                widgets.loader_group.add(&row);
            }
        }
        // 加载器行在运行时才加入分组；把补丁入口与应用行重新挂到末尾。
        widgets.loader_group.remove(&widgets.patch_row);
        widgets.loader_group.remove(&widgets.apply_row);
        widgets.loader_group.add(&widgets.patch_row);
        widgets.loader_group.add(&widgets.apply_row);

        let input = sender.input_sender().clone();
        glib::idle_add_local_once(move || {
            let _ = input.send(GeneralMsg::Started);
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        self.handle(message, &sender);
        self.finish_update(&sender);
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        self.handle_command(message, &sender);
        self.finish_update(&sender);
    }
}
