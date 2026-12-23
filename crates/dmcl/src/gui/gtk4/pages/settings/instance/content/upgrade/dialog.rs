//! 升级确认对话框：列出将要替换的根项目版本与一并补齐的依赖。

use std::collections::HashSet;
use std::sync::Arc;

use dmcl_content::{ContentType, ProjectRef, UpgradePlan};
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::content_icon_name;
use crate::gui::gtk4::widgets::online_icon::{IconCache, load_icon};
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
    Shown,
    Confirm,
    Cancel,
    Closed,
}

/// 升级确认对话框：列出将要替换的根项目版本与一并补齐的依赖。
pub(crate) struct UpgradeDialog {
    rows: FactoryVecDeque<UpgradeDialogRow>,
}

#[relm4::component(pub(crate))]
impl Component for UpgradeDialog {
    type Init = UpgradeDialogInit;
    type Input = UpgradeDialogMsg;
    type Output = UpgradeDialogOut;
    type CommandOutput = ();

    view! {
        adw::Dialog {
            set_title: "确认升级",
            set_content_width: 640,
            set_content_height: 520,
            connect_closed[input = sender.input_sender().clone()] => move |_| {
                let _ = input.send(UpgradeDialogMsg::Closed);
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
            .launch(adw::PreferencesGroup::new())
            .detach();
        {
            let mut guard = rows.guard();
            for item in dialog_items(&plan, kind) {
                guard.push_back(UpgradeDialogRowInit {
                    item,
                    source: source.clone(),
                    icons: Arc::clone(&icons),
                });
            }
        }
        let model = Self { rows };
        let rows_group = model.rows.widget().clone();
        let widgets = view_output!();
        set_dialog_scroll_margins(&widgets.rows_group);
        set_dialog_bottom_margins(&widgets.confirm_actions);

        let input = sender.input_sender().clone();
        glib::idle_add_local_once(move || {
            let _ = input.send(UpgradeDialogMsg::Shown);
            root.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            UpgradeDialogMsg::Shown => {
                for index in 0..self.rows.len() {
                    self.rows.send(index, UpgradeDialogRowMsg::LoadIcon);
                }
            }
            UpgradeDialogMsg::Confirm => {
                let _ = sender.output(UpgradeDialogOut::Confirmed);
                let _ = root.close();
            }
            UpgradeDialogMsg::Cancel => {
                let _ = root.close();
            }
            UpgradeDialogMsg::Closed => {
                let _ = sender.output(UpgradeDialogOut::Closed);
            }
        }
    }
}

struct UpgradeDialogRowInit {
    item: UpgradeDialogItem,
    source: Source,
    icons: IconCache,
}

#[derive(Debug)]
enum UpgradeDialogRowMsg {
    LoadIcon,
}

#[derive(Debug)]
enum UpgradeDialogRowCmd {
    Icon(Option<gdk::Texture>),
}

struct UpgradeDialogRow {
    title: String,
    provider: &'static str,
    subtitle: String,
    dependency: bool,
    icon_name: &'static str,
    icon_url: Option<String>,
    texture: Option<gdk::Texture>,
    requested: bool,
    source: Source,
    icons: IconCache,
}

#[relm4::factory]
impl FactoryComponent for UpgradeDialogRow {
    type Init = UpgradeDialogRowInit;
    type Input = UpgradeDialogRowMsg;
    type Output = ();
    type CommandOutput = UpgradeDialogRowCmd;
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: false,
            set_title: &self.title,
            set_title_lines: 1,
            set_subtitle: &self.subtitle,
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,
                set_size_request: (40, 40),
                set_halign: gtk::Align::Center,

                adw::Clamp {
                    set_maximum_size: 40,
                    set_tightening_threshold: 40,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: self.texture.is_some(),

                    gtk::Picture {
                        set_content_fit: gtk::ContentFit::Contain,
                        set_can_shrink: true,
                        #[watch]
                        set_paintable: self.texture.as_ref(),
                    },
                },

                gtk::Image {
                    set_icon_name: Some(self.icon_name),
                    set_pixel_size: 28,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    add_css_class: "dim-label",
                    #[watch]
                    set_visible: self.texture.is_none(),
                },
            },

            add_suffix = &gtk::Label {
                set_label: self.provider,
                add_css_class: "caption",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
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

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let UpgradeDialogRowInit {
            item,
            source,
            icons,
        } = init;
        Self {
            title: item.title,
            provider: item.provider,
            subtitle: item.subtitle,
            dependency: item.dependency,
            icon_name: item.icon_name,
            icon_url: item.icon_url,
            texture: None,
            requested: false,
            source,
            icons,
        }
    }

    fn update(&mut self, message: UpgradeDialogRowMsg, sender: FactorySender<Self>) {
        match message {
            UpgradeDialogRowMsg::LoadIcon => {
                if self.requested {
                    return;
                }
                let Some(url) = self.icon_url.clone() else {
                    return;
                };
                self.requested = true;
                let source = self.source.clone();
                let icons = Arc::clone(&self.icons);
                sender.oneshot_command(async move {
                    UpgradeDialogRowCmd::Icon(load_icon(&source, &icons, &url).await)
                });
            }
        }
    }

    fn update_cmd(&mut self, message: UpgradeDialogRowCmd, _sender: FactorySender<Self>) {
        match message {
            UpgradeDialogRowCmd::Icon(icon) => {
                if icon.is_some() || self.texture.is_none() {
                    self.texture = icon;
                }
            }
        }
    }
}
