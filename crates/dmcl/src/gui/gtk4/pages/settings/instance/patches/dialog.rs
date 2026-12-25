//! 补丁对话框：展示并编辑待应用的补丁列表，关闭时把副本交回「实例」分类。

use std::path::PathBuf;

use dmcl_mcpatch::VersionJsonPatch;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::pages::settings::common::drag_list;
use crate::gui::gtk4::set_dialog_bottom_margins;

use super::{PatchEditor, RowAction};

pub(crate) struct PatchesDialogInit {
    pub window: gtk::Window,
    pub editor: PatchEditor,
}

/// 补丁对话框收到的消息。
#[derive(Debug)]
pub(crate) enum PatchesDialogMsg {
    Move(drag_list::DragMove),
    Toggle { key: String, enabled: bool },
    Remove(String),
    Add,
    ImportPicked(PathBuf),
    Closed,
}

#[derive(Debug)]
pub(crate) enum PatchesDialogCmd {
    Imported(Result<Box<VersionJsonPatch>, String>),
}

pub(crate) struct PatchesDialog {
    editor: PatchEditor,
    rows: FactoryVecDeque<PatchRow>,
    notice: Option<String>,
}

impl PatchesDialog {
    fn refresh_rows(&mut self) {
        let inits: Vec<PatchRowInit> = self
            .editor
            .items
            .iter()
            .map(|item| PatchRowInit {
                key: item.key().to_string(),
                title: item.title().to_string(),
                version: item.version().map(str::to_string),
                subtitle: item.subtitle(),
                action: item.action(),
            })
            .collect();
        let mut guard = self.rows.guard();
        guard.clear();
        for init in inits {
            guard.push_back(init);
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for PatchesDialog {
    type Init = PatchesDialogInit;
    type Input = PatchesDialogMsg;
    type Output = PatchEditor;
    type CommandOutput = PatchesDialogCmd;

    view! {
        adw::Dialog {
            set_title: "调整补丁",
            set_content_width: 560,
            set_content_height: 620,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(PatchesDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    append = &adw::PreferencesPage {
                        set_vexpand: true,

                        #[local_ref]
                        patch_group -> adw::PreferencesGroup {
                            add = &adw::ActionRow {
                                set_title: "Minecraft",
                                set_use_markup: false,
                                set_activatable: false,
                                add_suffix = &gtk::Label {
                                    set_label: model.editor.mc_version(),
                                    add_css_class: "caption",
                                    add_css_class: "dim-label",
                                    set_valign: gtk::Align::Center,
                                },
                            },
                        },

                        add = &adw::PreferencesGroup {
                            adw::ActionRow {
                                set_title: "添加补丁",
                                set_subtitle: "从 JSON 文件导入补丁",
                                set_use_markup: false,
                                set_activatable: false,
                                add_suffix = &gtk::Button {
                                    set_label: "添加",
                                    set_valign: gtk::Align::Center,
                                    connect_clicked[sender] => move |_| {
                                        sender.input(PatchesDialogMsg::Add);
                                    },
                                },
                            },
                        },
                    },

                    #[name(notice)]
                    append = &gtk::Label {
                        #[watch]
                        set_visible: model.notice.is_some(),
                        #[watch]
                        set_label: model.notice.as_deref().unwrap_or_default(),
                        add_css_class: "error",
                        set_xalign: 0.0,
                        set_wrap: true,
                        set_use_markup: false,
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PatchesDialogInit { window, editor } = init;
        let rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .forward(sender.input_sender(), |out| match out {
                PatchRowOut::Move(mv) => PatchesDialogMsg::Move(mv),
                PatchRowOut::Toggle { key, enabled } => PatchesDialogMsg::Toggle { key, enabled },
                PatchRowOut::Remove(key) => PatchesDialogMsg::Remove(key),
            });
        let mut model = Self {
            editor,
            rows,
            notice: None,
        };
        let patch_group = model.rows.widget().clone();
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.notice);
        model.refresh_rows();
        glib::idle_add_local_once(move || {
            root.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            PatchesDialogMsg::Move(mv) => {
                self.editor.move_item(mv);
                self.refresh_rows();
            }
            PatchesDialogMsg::Toggle { key, enabled } => {
                match self.editor.toggle_builtin(&key, enabled) {
                    Ok(()) => self.notice = None,
                    Err(err) => self.notice = Some(err),
                }
                self.refresh_rows();
            }
            PatchesDialogMsg::Remove(key) => {
                self.editor.remove_user(&key);
                self.refresh_rows();
            }
            PatchesDialogMsg::Add => {
                self.notice = None;
                choose_patch_file(&sender);
            }
            PatchesDialogMsg::ImportPicked(path) => {
                sender.oneshot_command(async move {
                    let result = match tokio::fs::read_to_string(&path).await {
                        Ok(text) => serde_json::from_str::<VersionJsonPatch>(&text)
                            .map(Box::new)
                            .map_err(|err| format!("无法解析补丁 JSON：{err}")),
                        Err(err) => Err(format!("无法读取补丁文件 {}：{err}", path.display())),
                    };
                    PatchesDialogCmd::Imported(result)
                });
            }
            PatchesDialogMsg::Closed => {
                let _ = sender.output(self.editor.clone());
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            PatchesDialogCmd::Imported(result) => {
                match result.and_then(|patch| self.editor.add_user(*patch)) {
                    Ok(()) => {
                        self.notice = None;
                        self.refresh_rows();
                    }
                    Err(err) => self.notice = Some(err),
                }
            }
        }
    }
}

/// 用系统文件选择器导入补丁 JSON；结果通过克隆的消息发送者送回。
fn choose_patch_file(sender: &ComponentSender<PatchesDialog>) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let dialog = gtk::FileDialog::builder()
        .title("选择补丁文件")
        .accept_label("导入")
        .build();
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("JSON 补丁"));
    filter.add_pattern("*.json");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    dialog.set_filters(Some(&filters));
    dialog.set_default_filter(Some(&filter));
    let input = sender.input_sender().clone();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            let _ = input.send(PatchesDialogMsg::ImportPicked(path));
        }
    });
}

struct PatchRowInit {
    key: String,
    title: String,
    version: Option<String>,
    subtitle: String,
    action: RowAction,
}

#[derive(Debug)]
enum PatchRowMsg {
    Move(drag_list::DragMove),
}

/// 补丁列表里的一行（不含固定的 Minecraft 行）。
struct PatchRow {
    key: String,
    title: String,
    version: Option<String>,
    subtitle: String,
    action: RowAction,
}

#[derive(Debug)]
enum PatchRowOut {
    Move(drag_list::DragMove),
    Toggle { key: String, enabled: bool },
    Remove(String),
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for PatchRow {
    type Init = PatchRowInit;
    type Input = PatchRowMsg;
    type Output = PatchRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: false,
            set_title: &self.title,
            set_subtitle: &self.subtitle,
            set_activatable: false,

            #[name(drag_handle)]
            add_prefix = &gtk::Image {},

            add_suffix = &gtk::Label {
                #[watch]
                set_visible: self.version.is_some(),
                #[watch]
                set_label: self.version.as_deref().unwrap_or_default(),
                add_css_class: "caption",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
            },

            #[name(toggle)]
            add_suffix = &gtk::Switch {
                set_valign: gtk::Align::Center,
                set_visible: self.action.has_switch(),
                set_active: self.action.enabled(),
            },

            #[name(remove_button)]
            add_suffix = &gtk::Button {
                set_icon_name: "user-trash-symbolic",
                set_tooltip_text: Some("移除补丁"),
                add_css_class: "flat",
                add_css_class: "error",
                set_valign: gtk::Align::Center,
                set_visible: self.action == RowAction::User,
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self {
            key: init.key,
            title: init.title,
            version: init.version,
            subtitle: init.subtitle,
            action: init.action,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();

        match self.action {
            RowAction::Builtin { .. } => {
                let key = self.key.clone();
                let output = sender.output_sender().clone();
                widgets.toggle.connect_active_notify(move |switch| {
                    let _ = output.send(PatchRowOut::Toggle {
                        key: key.clone(),
                        enabled: switch.is_active(),
                    });
                });
            }
            RowAction::User => {
                let key = self.key.clone();
                let output = sender.output_sender().clone();
                widgets.remove_button.connect_clicked(move |_| {
                    let _ = output.send(PatchRowOut::Remove(key.clone()));
                });
            }
            RowAction::Loader => {}
        }

        let input = sender.input_sender().clone();
        drag_list::attach(
            root.upcast_ref(),
            &widgets.drag_handle,
            self.key.clone(),
            move |mv| {
                let _ = input.send(PatchRowMsg::Move(mv));
            },
        );

        widgets
    }

    fn update(&mut self, message: PatchRowMsg, sender: FactorySender<Self>) {
        match message {
            PatchRowMsg::Move(mv) => {
                let _ = sender.output(PatchRowOut::Move(mv));
            }
        }
    }
}
