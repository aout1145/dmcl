//! 更换实例图标模态对话框：自动、内置图标或自定义图片。

use std::path::PathBuf;

use dmcl_config::InstanceIcon as StoredIcon;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::dialog_content;
use crate::widgets::instance_icon::{BUILTIN_ICONS, IconChoice, IconKind, choose_icon_file};

/// 内置图标网格的样式：去掉 FlowBox 默认的 child 内边距，让 7 列磁贴排得紧凑。
pub(crate) const CSS: &str = "\
.dmcl-icon-grid > flowboxchild { padding: 0; background: none; min-width: 0; }
.dmcl-icon-tile { padding: 4px 2px; min-height: 0; }
.dmcl-icon-tile-selected,
.dmcl-icon-tile-selected:hover,
.dmcl-icon-tile-selected:active {
    background-color: color-mix(in srgb, var(--accent-bg-color) 18%, transparent);
    box-shadow: inset 0 0 0 2px var(--accent-bg-color);
}";

pub(crate) struct IconPickerInit {
    pub(crate) window: gtk::Window,
    pub(crate) current: IconChoice,
    pub(crate) auto_texture: Option<gdk::Texture>,
    /// 已有可复用的自定义图标文件（`logo.png` 或本次会话选过的图片）。
    pub(crate) existing_custom: Option<PathBuf>,
}

#[derive(Debug)]
pub(crate) enum IconPickerOut {
    Picked(IconChoice),
    Closed,
}

#[derive(Debug)]
pub(crate) enum IconPickerMsg {
    SelectAuto,
    SelectBuiltin,
    SelectCustom,
    PickBuiltin(StoredIcon),
    ChooseCustom,
    CustomPicked(PathBuf),
    SetBusy(bool),
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PickerMode {
    Auto,
    Builtin,
    Custom,
}

pub(crate) struct IconPicker {
    mode: PickerMode,
    auto_texture: Option<gdk::Texture>,
    selected_builtin: Option<StoredIcon>,
    builtin_texture: Option<gdk::Texture>,
    selected_custom: Option<PathBuf>,
    custom_texture: Option<gdk::Texture>,
    tiles: FactoryVecDeque<BuiltinIconTile>,
    busy: bool,
    error: Option<String>,
}

impl IconPicker {
    fn builtin_selected(&self) -> bool {
        self.mode == PickerMode::Builtin
    }

    fn builtin_subtitle(&self) -> &'static str {
        if self.builtin_selected() {
            "在下方选择一个图标"
        } else {
            "从内置的方块与加载器图标中选择"
        }
    }

    fn custom_subtitle(&self) -> &'static str {
        if self.selected_custom.is_some() {
            "使用已有图片，点击右侧图标可重新选择"
        } else {
            "选择本地图片作为实例图标"
        }
    }

    fn refresh_builtin_selection(&self) {
        for index in 0..self.tiles.len() {
            let selected = self
                .tiles
                .get(index)
                .is_some_and(|tile| Some(tile.icon) == self.selected_builtin);
            self.tiles.send(index, TileMsg::SetSelected(selected));
        }
    }

    fn emit_choice(choice: IconChoice, sender: &ComponentSender<Self>) {
        let _ = sender.output(IconPickerOut::Picked(choice));
    }

    fn choose_custom(sender: &ComponentSender<Self>) {
        let input = sender.input_sender().clone();
        choose_icon_file(move |path| {
            let _ = input.send(IconPickerMsg::CustomPicked(path));
        });
    }
}

#[relm4::component(pub(crate))]
impl Component for IconPicker {
    type Init = IconPickerInit;
    type Input = IconPickerMsg;
    type Output = IconPickerOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: "更换实例图标",
            set_follows_content_size: true,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(IconPickerMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_size_request: (520, -1),
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,
                    set_propagate_natural_height: true,
                    set_max_content_height: 520,

                    dialog_content(12) {
                        gtk::ListBox {
                            add_css_class: "boxed-list",
                            set_selection_mode: gtk::SelectionMode::None,
                            #[watch]
                            set_sensitive: !model.busy,

                            #[name(auto_row)]
                            adw::ActionRow {
                                set_title: "自动",
                                set_subtitle: "按版本类型与加载器自动选择",
                                set_use_markup: false,
                                set_activatable: true,

                                add_prefix: auto_radio = &gtk::CheckButton {
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    #[block_signal(auto_radio_handler)]
                                    set_active: model.mode == PickerMode::Auto,
                                    connect_toggled[sender] => move |button| {
                                        if button.is_active() {
                                            sender.input(IconPickerMsg::SelectAuto);
                                        }
                                    } @auto_radio_handler,
                                },

                                add_suffix = &gtk::Box {
                                    set_size_request: (32, 32),
                                    set_halign: gtk::Align::Center,
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    set_visible: model.auto_texture.is_some(),

                                    adw::Clamp {
                                        set_maximum_size: 32,
                                        set_tightening_threshold: 32,

                                        gtk::Picture {
                                            set_content_fit: gtk::ContentFit::Contain,
                                            set_can_shrink: true,
                                            set_paintable: model.auto_texture.as_ref(),
                                        },
                                    },
                                },
                            },

                            #[name(builtin_row)]
                            adw::ActionRow {
                                set_title: "内置",
                                set_use_markup: false,
                                #[watch]
                                set_subtitle: model.builtin_subtitle(),
                                set_activatable: true,

                                add_prefix: builtin_radio = &gtk::CheckButton {
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    #[block_signal(builtin_radio_handler)]
                                    set_active: model.mode == PickerMode::Builtin,
                                    connect_toggled[sender] => move |button| {
                                        if button.is_active() {
                                            sender.input(IconPickerMsg::SelectBuiltin);
                                        }
                                    } @builtin_radio_handler,
                                },

                                add_suffix = &gtk::Box {
                                    set_size_request: (32, 32),
                                    set_halign: gtk::Align::Center,
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    set_visible: model.selected_builtin.is_some(),

                                    adw::Clamp {
                                        set_maximum_size: 32,
                                        set_tightening_threshold: 32,

                                        gtk::Picture {
                                            set_content_fit: gtk::ContentFit::Contain,
                                            set_can_shrink: true,
                                            #[watch]
                                            set_paintable: model.builtin_texture.as_ref(),
                                        },
                                    },
                                },
                            },

                            #[name(grid_row)]
                            gtk::ListBoxRow {
                                set_activatable: false,
                                set_selectable: false,
                                #[watch]
                                set_visible: model.builtin_selected(),

                                gtk::Box {
                                    set_margin_top: 12,
                                    set_margin_bottom: 12,
                                    set_margin_start: 12,
                                    set_margin_end: 12,

                                    #[local_ref]
                                    tiles_box -> gtk::FlowBox {
                                        add_css_class: "dmcl-icon-grid",
                                        set_selection_mode: gtk::SelectionMode::None,
                                        set_homogeneous: true,
                                        set_min_children_per_line: 7,
                                        set_max_children_per_line: 7,
                                        set_column_spacing: 4,
                                        set_row_spacing: 4,
                                        set_activate_on_single_click: false,
                                    },
                                },
                            },

                            #[name(custom_row)]
                            adw::ActionRow {
                                set_title: "自定义",
                                set_use_markup: false,
                                #[watch]
                                set_subtitle: model.custom_subtitle(),
                                set_activatable: true,

                                add_prefix: custom_radio = &gtk::CheckButton {
                                    set_valign: gtk::Align::Center,
                                    #[watch]
                                    #[block_signal(custom_radio_handler)]
                                    set_active: model.mode == PickerMode::Custom,
                                    connect_toggled[sender] => move |button| {
                                        if button.is_active() {
                                            sender.input(IconPickerMsg::SelectCustom);
                                        }
                                    } @custom_radio_handler,
                                },

                                add_suffix = &gtk::Button {
                                    add_css_class: "flat",
                                    set_valign: gtk::Align::Center,
                                    set_tooltip_text: Some("重新选择图片"),
                                    #[watch]
                                    set_visible: model.custom_texture.is_some(),
                                    connect_clicked[sender] => move |_| {
                                        sender.input(IconPickerMsg::ChooseCustom);
                                    },

                                    gtk::Box {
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
                                                set_paintable: model.custom_texture.as_ref(),
                                            },
                                        },
                                    },
                                },
                            },
                        },

                        #[name(error_label)]
                        gtk::Label {
                            add_css_class: "error",
                            set_wrap: true,
                            set_xalign: 0.0,
                            set_use_markup: false,
                            #[watch]
                            set_label: model.error.as_deref().unwrap_or_default(),
                            #[watch]
                            set_visible: model.error.is_some(),
                        },
                    }
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let IconPickerInit {
            window,
            current,
            auto_texture,
            existing_custom,
        } = init;

        let existing_texture = existing_custom
            .as_ref()
            .and_then(|path| gdk::Texture::from_filename(path).ok());
        let (mode, selected_builtin, builtin_texture, selected_custom, custom_texture) =
            match current {
                IconChoice::Auto => (
                    PickerMode::Auto,
                    None,
                    None,
                    existing_custom,
                    existing_texture,
                ),
                IconChoice::Builtin(icon) => (
                    PickerMode::Builtin,
                    Some(icon),
                    IconKind::from_stored(icon).and_then(|kind| kind.texture()),
                    existing_custom,
                    existing_texture,
                ),
                IconChoice::Custom(path) => (
                    PickerMode::Custom,
                    None,
                    None,
                    Some(path.clone()),
                    gdk::Texture::from_filename(&path).ok().or(existing_texture),
                ),
            };

        let mut tiles: FactoryVecDeque<BuiltinIconTile> = FactoryVecDeque::builder()
            .launch(gtk::FlowBox::new())
            .forward(sender.input_sender(), IconPickerMsg::PickBuiltin);
        {
            let mut guard = tiles.guard();
            for (icon, kind) in BUILTIN_ICONS {
                guard.push_back((icon, kind, selected_builtin == Some(icon)));
            }
        }

        let tiles_box = tiles.widget().clone();
        let model = IconPicker {
            mode,
            auto_texture,
            selected_builtin,
            builtin_texture,
            selected_custom,
            custom_texture,
            tiles,
            busy: false,
            error: None,
        };
        let widgets = view_output!();
        widgets.builtin_radio.set_group(Some(&widgets.auto_radio));
        widgets.custom_radio.set_group(Some(&widgets.auto_radio));
        widgets
            .auto_row
            .set_activatable_widget(Some(&widgets.auto_radio));
        widgets
            .builtin_row
            .set_activatable_widget(Some(&widgets.builtin_radio));
        widgets
            .custom_row
            .set_activatable_widget(Some(&widgets.custom_radio));
        widgets
            .auto_radio
            .update_property(&[gtk::accessible::Property::Label("自动")]);
        widgets
            .builtin_radio
            .update_property(&[gtk::accessible::Property::Label("内置")]);
        widgets
            .custom_radio
            .update_property(&[gtk::accessible::Property::Label("自定义")]);
        glib::idle_add_local_once(move || {
            root.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            IconPickerMsg::SelectAuto => {
                self.mode = PickerMode::Auto;
                self.error = None;
                Self::emit_choice(IconChoice::Auto, &sender);
            }
            IconPickerMsg::SelectBuiltin => {
                self.mode = PickerMode::Builtin;
                self.error = None;
            }
            IconPickerMsg::SelectCustom => {
                self.error = None;
                if let Some(path) = self.selected_custom.clone() {
                    self.mode = PickerMode::Custom;
                    Self::emit_choice(IconChoice::Custom(path), &sender);
                } else {
                    Self::choose_custom(&sender);
                }
            }
            IconPickerMsg::PickBuiltin(icon) => {
                self.mode = PickerMode::Builtin;
                self.selected_builtin = Some(icon);
                self.builtin_texture = IconKind::from_stored(icon).and_then(|kind| kind.texture());
                self.error = None;
                self.refresh_builtin_selection();
                Self::emit_choice(IconChoice::Builtin(icon), &sender);
            }
            IconPickerMsg::ChooseCustom => Self::choose_custom(&sender),
            IconPickerMsg::CustomPicked(path) => {
                let Ok(texture) = gdk::Texture::from_filename(&path) else {
                    self.error = Some("无法读取图标图片".to_string());
                    return;
                };
                self.mode = PickerMode::Custom;
                self.selected_custom = Some(path.clone());
                self.custom_texture = Some(texture);
                self.error = None;
                Self::emit_choice(IconChoice::Custom(path), &sender);
            }
            IconPickerMsg::SetBusy(busy) => {
                self.busy = busy;
            }
            IconPickerMsg::Closed => {
                let _ = sender.output(IconPickerOut::Closed);
            }
        }
    }
}

#[derive(Debug)]
enum TileMsg {
    SetSelected(bool),
}

struct BuiltinIconTile {
    icon: StoredIcon,
    label: &'static str,
    texture: Option<gdk::Texture>,
    selected: bool,
}

impl BuiltinIconTile {
    fn css_classes(&self) -> Vec<&'static str> {
        let mut classes = vec!["flat", "dmcl-icon-tile"];
        if self.selected {
            classes.push("dmcl-icon-tile-selected");
        }
        classes
    }
}

#[relm4::factory]
impl FactoryComponent for BuiltinIconTile {
    type Init = (StoredIcon, IconKind, bool);
    type Input = TileMsg;
    type Output = StoredIcon;
    type CommandOutput = ();
    type ParentWidget = gtk::FlowBox;
    type Index = DynamicIndex;

    view! {
        gtk::Button {
            #[watch]
            set_css_classes: &self.css_classes(),
            set_halign: gtk::Align::Fill,
            set_valign: gtk::Align::Center,
            set_height_request: 68,
            set_tooltip_text: Some(self.label),

            gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 4,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,

                gtk::Box {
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
                            set_paintable: self.texture.as_ref(),
                        },
                    },
                },

                gtk::Label {
                    set_label: self.label,
                    set_justify: gtk::Justification::Center,
                    set_ellipsize: gtk::pango::EllipsizeMode::End,
                    add_css_class: "caption",
                },
            },

            connect_clicked[sender, icon = self.icon] => move |_| {
                let _ = sender.output(icon);
            },
        }
    }

    fn init_model(
        (icon, kind, selected): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self {
            icon,
            label: kind.label(),
            texture: kind.texture(),
            selected,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::FlowBoxChild,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            TileMsg::SetSelected(selected) => self.selected = selected,
        }
    }
}
