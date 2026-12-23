//! 重命名实例对话框：输入名称并实时校验，确认后把新名称交给「实例」分类执行重命名。

use std::path::{Path, PathBuf};

use dmcl_install::validate_version_name;
use dmcl_mcmeta::layout::version_dir;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::set_dialog_bottom_margins;

pub(super) struct RenameDialogInit {
    pub(super) window: gtk::Window,
    pub(super) root_path: PathBuf,
    pub(super) current_name: String,
}

#[derive(Debug)]
pub(crate) enum RenameDialogOut {
    Confirmed(String),
    Closed,
}

#[derive(Debug)]
pub(super) enum RenameDialogMsg {
    NameChanged(String),
    Confirm,
    Cancel,
    Closed,
}

pub(super) struct RenameDialog {
    root_path: PathBuf,
    current_name: String,
    name_text: String,
}

impl RenameDialog {
    fn error_text(&self) -> Option<String> {
        rename_error(&self.root_path, &self.current_name, &self.name_text)
    }

    fn can_confirm(&self) -> bool {
        self.name_text != self.current_name && self.error_text().is_none()
    }
}

#[relm4::component(pub(super))]
impl Component for RenameDialog {
    type Init = RenameDialogInit;
    type Input = RenameDialogMsg;
    type Output = RenameDialogOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: "重命名实例",
            set_content_width: 460,
            set_content_height: 220,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(RenameDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {
                    set_show_start_title_buttons: false,
                    set_show_end_title_buttons: false,

                    pack_start = &gtk::Button::with_label("取消") {
                        connect_clicked[sender] => move |_| {
                            sender.input(RenameDialogMsg::Cancel);
                        },
                    },

                    pack_end = &gtk::Button::with_label("重命名") {
                        add_css_class: "suggested-action",
                        #[watch]
                        set_sensitive: model.can_confirm(),
                        connect_clicked[sender] => move |_| {
                            sender.input(RenameDialogMsg::Confirm);
                        },
                    },
                },

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,

                    append = &adw::PreferencesPage {
                        set_vexpand: true,

                        add = &adw::PreferencesGroup {
                            #[name(name_row)]
                            add = &adw::EntryRow {
                                set_title: "实例名称",
                                #[track = "model.name_text != name_row.text().as_str()"]
                                #[block_signal(name_handler)]
                                set_text: &model.name_text,

                                connect_changed[sender] => move |row| {
                                    sender.input(RenameDialogMsg::NameChanged(row.text().to_string()));
                                } @name_handler,

                                connect_apply[sender] => move |_| {
                                    sender.input(RenameDialogMsg::Confirm);
                                },
                            },
                        },
                    },

                    #[name(notice)]
                    append = &gtk::Label {
                        #[watch]
                        set_visible: model.error_text().is_some(),
                        #[watch]
                        set_label: model.error_text().as_deref().unwrap_or_default(),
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
        let RenameDialogInit {
            window,
            root_path,
            current_name,
        } = init;
        let model = Self {
            root_path,
            current_name: current_name.clone(),
            name_text: current_name,
        };
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.notice);
        glib::idle_add_local_once(move || {
            root.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            RenameDialogMsg::NameChanged(text) => self.name_text = text,
            RenameDialogMsg::Confirm => {
                if self.can_confirm() {
                    let _ = sender.output(RenameDialogOut::Confirmed(self.name_text.clone()));
                    root.close();
                }
            }
            RenameDialogMsg::Cancel => {
                let _ = root.close();
            }
            RenameDialogMsg::Closed => {
                let _ = sender.output(RenameDialogOut::Closed);
            }
        }
    }
}

/// 重命名对话框的实时校验：返回要显示的提示，`None` 表示名称可以提交。
fn rename_error(root: &Path, current: &str, name: &str) -> Option<String> {
    if name == current {
        return None;
    }
    if let Err(err) = validate_version_name(name) {
        return Some(err.to_string());
    }
    version_dir(root, name)
        .exists()
        .then(|| "实例已经存在。".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::layout::version_dir;

    #[test]
    fn rename_validation_rejects_invalid_and_existing_names() {
        let root = std::env::temp_dir().join(format!(
            "dmcl-instance-rename-dialog-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(version_dir(&root, "taken")).unwrap();

        assert_eq!(rename_error(&root, "old", "old"), None);
        assert!(rename_error(&root, "old", "a/b").is_some());
        assert_eq!(
            rename_error(&root, "old", "taken").as_deref(),
            Some("实例已经存在。")
        );
        assert_eq!(rename_error(&root, "old", "fresh"), None);

        std::fs::remove_dir_all(&root).unwrap();
    }
}
