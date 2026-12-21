//! 升级确认对话框：列出将要替换的根项目版本与一并补齐的依赖。

use std::collections::HashSet;
use std::sync::Arc;

use dmcl_content::{ContentType, ProjectRef, UpgradePlan};
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::content_icon_name;
use crate::gui::gtk4::widgets::online_icon::{IconCache, OnlineIcon, spawn_icon_load};
use crate::gui::gtk4::{set_dialog_bottom_margins, set_dialog_scroll_margins};

fn dialog_items(plan: &UpgradePlan, kind: ContentType) -> Vec<UpgradeDialogItem> {
    let roots: HashSet<&ProjectRef> = plan.roots.iter().map(|root| &root.project).collect();
    let mut out = Vec::new();
    for root in &plan.roots {
        out.push(UpgradeDialogItem {
            title: root.title.clone(),
            provider: root.project.provider.display_name(),
            subtitle: format!("{} → {}", root.current_version, root.new_version),
            icon_url: root.summary.icon_url.clone(),
            icon_name: content_icon_name(kind),
            dependency: false,
        });
    }
    for item in &plan.pending {
        if roots.contains(&item.summary.project) {
            continue;
        }
        let fallback = item
            .version
            .primary_file()
            .map(|file| file.filename.as_str())
            .unwrap_or("");
        let version = item.version.label(fallback);
        out.push(UpgradeDialogItem {
            title: item.summary.name.clone(),
            provider: item.summary.project.provider.display_name(),
            subtitle: version,
            icon_url: item.summary.icon_url.clone(),
            icon_name: content_icon_name(kind),
            dependency: true,
        });
    }
    out
}

#[derive(Debug, Clone)]
struct UpgradeDialogItem {
    title: String,
    provider: &'static str,
    subtitle: String,
    icon_url: Option<String>,
    icon_name: &'static str,
    dependency: bool,
}

pub(crate) struct UpgradeDialogInit {
    pub(crate) window: gtk::Window,
    pub(crate) plan: UpgradePlan,
    pub(crate) kind: ContentType,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum UpgradeDialogOut {
    Confirmed,
    Closed,
}

#[derive(Debug)]
pub(crate) enum UpgradeDialogMsg {
    Confirm,
    Cancel,
    Closed,
}

/// 升级确认对话框：列出将要替换的根项目版本与一并补齐的依赖。
pub(crate) struct UpgradeDialog {
    dialog: adw::Dialog,
    rows: FactoryVecDeque<UpgradeDialogRow>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for UpgradeDialog {
    type Init = UpgradeDialogInit;
    type Input = UpgradeDialogMsg;
    type Output = UpgradeDialogOut;

    view! {
        adw::Dialog {
            set_title: "确认升级",
            set_content_width: 640,
            set_content_height: 520,
            connect_closed[sender] => move |_| {
                sender.input(UpgradeDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::ScrolledWindow {
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,

                        #[local_ref]
                        rows_group -> adw::PreferencesGroup {},
                    },

                    #[name(confirm_actions)]
                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,

                        gtk::Button::with_label("取消") {
                            connect_clicked[sender] => move |_| {
                                sender.input(UpgradeDialogMsg::Cancel);
                            },
                        },

                        gtk::Button::with_label("升级") {
                            add_css_class: "suggested-action",
                            connect_clicked[sender] => move |_| {
                                sender.input(UpgradeDialogMsg::Confirm);
                            },
                        },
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
        let UpgradeDialogInit {
            window,
            plan,
            kind,
            source,
            icons,
        } = init;
        let mut rows: FactoryVecDeque<UpgradeDialogRow> = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .detach();
        {
            let mut guard = rows.guard();
            for item in dialog_items(&plan, kind) {
                guard.push_back((item, source.clone(), Arc::clone(&icons)));
            }
        }
        let model = Self {
            dialog: root.clone(),
            rows,
        };
        let rows_group = model.rows.widget();
        set_dialog_scroll_margins(rows_group);
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.confirm_actions);
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            UpgradeDialogMsg::Confirm => {
                let _ = sender.output(UpgradeDialogOut::Confirmed);
                self.dialog.close();
            }
            UpgradeDialogMsg::Cancel => {
                self.dialog.close();
            }
            UpgradeDialogMsg::Closed => {
                let _ = sender.output(UpgradeDialogOut::Closed);
            }
        }
    }
}

#[derive(Debug)]
enum UpgradeDialogRowMsg {
    Icon(Option<gtk::gdk::Texture>),
}

struct UpgradeDialogRow {
    title: String,
    subtitle: String,
    dependency: bool,
    icon: OnlineIcon,
    icon_url: Option<String>,
    source: Source,
    icons: IconCache,
}

#[relm4::factory]
impl FactoryComponent for UpgradeDialogRow {
    type Init = (UpgradeDialogItem, Source, IconCache);
    type Input = UpgradeDialogRowMsg;
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_title: &self.title,
            set_title_lines: 1,
            set_subtitle: &self.subtitle,
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Label {
                set_label: "新增依赖",
                add_css_class: "dmcl-content-badge",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
                set_visible: self.dependency,
            },
        }
    }

    fn init_model(
        (item, source, icons): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let title = glib::markup_escape_text(&item.title);
        let provider = glib::markup_escape_text(item.provider);
        let subtitle = glib::markup_escape_text(&item.subtitle);
        Self {
            title: format!("{title} <span size=\"small\" alpha=\"60%\">{provider}</span>"),
            subtitle: subtitle.to_string(),
            dependency: item.dependency,
            icon: OnlineIcon::new(40, 40, item.icon_name, 28),
            source,
            icons,
            icon_url: item.icon_url,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        if let Some(url) = self.icon_url.clone() {
            let source = self.source.clone();
            let icons = Arc::clone(&self.icons);
            spawn_icon_load(source, icons, url, move |icon| {
                let _ = sender.input_sender().send(UpgradeDialogRowMsg::Icon(icon));
            });
        }
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            UpgradeDialogRowMsg::Icon(icon) => self.icon.set_icon(icon.as_ref()),
        }
    }
}
