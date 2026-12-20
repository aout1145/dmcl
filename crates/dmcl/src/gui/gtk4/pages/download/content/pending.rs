//! 待下载列表对话框与手动改选版本。

use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ContentType, Providers, ResolvedContent, VersionSummary};
use dmcl_mirror::Source;

use super::versions::{VersionBrowser, VersionBrowserInit};
use crate::gui::gtk4::widgets::online_icon::{IconCache, OnlineIcon, spawn_icon_load};
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

/// 待下载列表在解析完成前显示的阶段；只有 `Ready` 时允许操作列表。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PendingStage {
    Ready,
    LockingInstance,
    Resolving,
}

impl PendingStage {
    pub(crate) fn is_loading(self) -> bool {
        self != Self::Ready
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ready => "",
            Self::LockingInstance => "正在获取实例锁…",
            Self::Resolving => "正在解析依赖…",
        }
    }
}

pub(crate) struct PendingInit {
    pub(crate) id: u64,
    pub(crate) window: gtk::Window,
    pub(crate) providers: Arc<Providers>,
    pub(crate) pending: Vec<ResolvedContent>,
    pub(crate) stage: PendingStage,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
    pub(crate) kind: ContentType,
}

#[derive(Debug)]
pub(crate) enum PendingOut {
    Remove(usize),
    Replace {
        index: usize,
        version: Box<VersionSummary>,
    },
    Submit,
    Closed(u64),
}

#[derive(Debug)]
pub(crate) enum PendingMsg {
    SetItems(Vec<ResolvedContent>),
    SetStage(PendingStage),
    RowAction(PendingRowOut),
    ChooserOut(ChooserOut),
    Submit,
    Closed,
}

pub(crate) struct PendingDialog {
    id: u64,
    dialog: adw::Dialog,
    window: gtk::Window,
    providers: Arc<Providers>,
    pending: Vec<ResolvedContent>,
    stage: PendingStage,
    source: Source,
    icons: IconCache,
    game_version: Option<String>,
    loader: Option<String>,
    kind: ContentType,
    rows: FactoryVecDeque<PendingRow>,
    chooser: Option<Controller<VersionChooser>>,
    editing: Option<usize>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for PendingDialog {
    type Init = PendingInit;
    type Input = PendingMsg;
    type Output = PendingOut;

    view! {
        adw::Dialog {
            set_title: "待下载内容",
            set_content_width: 680,
            set_content_height: 560,
            connect_closed[sender] => move |_| {
                sender.input(PendingMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::Stack {
                        set_vexpand: true,

                        add_named[Some("loading")] = &gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 8,
                            set_halign: gtk::Align::Center,
                            set_valign: gtk::Align::Center,

                            adw::Spinner {
                                set_valign: gtk::Align::Center,
                            },

                            gtk::Label {
                                add_css_class: "dim-label",
                                #[watch]
                                set_label: model.stage.label(),
                            },
                        },

                        add_named[Some("content")] = &gtk::ScrolledWindow {
                            set_vexpand: true,
                            set_hscrollbar_policy: gtk::PolicyType::Never,

                            #[local_ref]
                            rows_group -> adw::PreferencesGroup {
                                set_margin_top: DIALOG_VERTICAL_PADDING,
                                set_margin_bottom: DIALOG_VERTICAL_PADDING,
                                set_margin_start: DIALOG_HORIZONTAL_PADDING,
                                set_margin_end: DIALOG_HORIZONTAL_PADDING,
                            },
                        },

                        #[watch]
                        set_visible_child_name: if model.stage.is_loading() { "loading" } else { "content" },
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,
                        set_margin_bottom: DIALOG_VERTICAL_PADDING,
                        set_margin_end: DIALOG_HORIZONTAL_PADDING,

                        gtk::Button::with_label("下载") {
                            add_css_class: "suggested-action",
                            #[watch]
                            set_sensitive: model.stage == PendingStage::Ready
                                && !model.pending.is_empty(),
                            connect_clicked[sender] => move |_| {
                                sender.input(PendingMsg::Submit);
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
        let PendingInit {
            id,
            window,
            providers,
            pending,
            stage,
            source,
            icons,
            game_version,
            loader,
            kind,
        } = init;
        let mut rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .forward(sender.input_sender(), PendingMsg::RowAction);
        {
            let mut guard = rows.guard();
            for item in &pending {
                guard.push_back((item.clone(), source.clone(), Arc::clone(&icons)));
            }
        }
        let dialog_window = window.clone();
        let model = PendingDialog {
            id,
            dialog: root.clone(),
            window,
            providers,
            pending,
            stage,
            source,
            icons,
            game_version,
            loader,
            kind,
            rows,
            chooser: None,
            editing: None,
        };
        let rows_group = model.rows.widget();
        let widgets = view_output!();
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&dialog_window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            PendingMsg::SetItems(pending) => {
                self.pending = pending;
                self.stage = PendingStage::Ready;
                {
                    let mut guard = self.rows.guard();
                    guard.clear();
                    for item in &self.pending {
                        guard.push_back((
                            item.clone(),
                            self.source.clone(),
                            Arc::clone(&self.icons),
                        ));
                    }
                }
            }
            PendingMsg::SetStage(stage) => {
                self.stage = stage;
            }
            PendingMsg::RowAction(action) => {
                if self.stage != PendingStage::Ready {
                    return;
                }
                match action {
                    PendingRowOut::Remove(index) => {
                        let index = index.current_index();
                        if index < self.pending.len() {
                            let _ = sender.output(PendingOut::Remove(index));
                        }
                    }
                    PendingRowOut::Edit(index) => {
                        let index = index.current_index();
                        if self.chooser.is_some() || self.editing.is_some() {
                            return;
                        }
                        let Some(item) = self.pending.get(index) else {
                            return;
                        };
                        self.editing = Some(index);
                        let title = format!("选择 {} 的版本", item.summary.name);
                        let recommendations_enabled = super::allows_recommendations(
                            self.kind,
                            self.game_version.as_deref(),
                            self.loader.as_deref(),
                        );
                        let controller = VersionChooser::builder()
                            .launch(ChooserInit {
                                window: self.window.clone(),
                                title,
                                providers: Arc::clone(&self.providers),
                                project: item.summary.project.clone(),
                                game_version: self.game_version.clone(),
                                loader: self.loader.clone(),
                                recommendations_enabled,
                            })
                            .forward(sender.input_sender(), PendingMsg::ChooserOut);
                        self.chooser = Some(controller);
                    }
                }
            }
            PendingMsg::ChooserOut(out) => match out {
                ChooserOut::Chosen(version) => {
                    if let Some(index) = self.editing.take() {
                        let _ = sender.output(PendingOut::Replace { index, version });
                    }
                }
                ChooserOut::Closed => {
                    self.chooser = None;
                    self.editing = None;
                }
            },
            PendingMsg::Submit => {
                if self.stage != PendingStage::Ready || self.pending.is_empty() {
                    return;
                }
                self.dialog.close();
                let _ = sender.output(PendingOut::Submit);
            }
            PendingMsg::Closed => {
                let _ = sender.output(PendingOut::Closed(self.id));
            }
        }
    }
}

#[derive(Debug)]
pub(crate) enum PendingRowOut {
    Edit(DynamicIndex),
    Remove(DynamicIndex),
}

#[derive(Debug)]
enum PendingRowMsg {
    Icon(Option<gdk::Texture>),
}

struct PendingRow {
    item: ResolvedContent,
    icon: OnlineIcon,
    source: Source,
    icons: IconCache,
}

impl PendingRow {
    fn title(&self) -> String {
        let title = glib::markup_escape_text(&self.item.summary.name);
        let provider = glib::markup_escape_text(self.item.summary.project.provider.display_name());
        format!("{title} <span size=\"small\" alpha=\"60%\">{provider}</span>")
    }

    fn subtitle(&self) -> String {
        if !self.item.version.display_name.trim().is_empty() {
            return self.item.version.display_name.clone();
        }
        if let Some(version) = self
            .item
            .version
            .version
            .as_deref()
            .filter(|version| !version.trim().is_empty())
        {
            return version.to_string();
        }
        self.item
            .version
            .primary_file()
            .map(|file| file.filename.clone())
            .unwrap_or_else(|| "没有文件".to_string())
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for PendingRow {
    type Init = (ResolvedContent, Source, IconCache);
    type Input = PendingRowMsg;
    type Output = PendingRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_title: &self.title(),
            set_title_lines: 1,
            set_subtitle: &self.subtitle(),
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Button::from_icon_name("document-edit-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some("更改版本"),
                connect_clicked[sender, index] => move |_| {
                    let _ = sender.output(PendingRowOut::Edit(index.clone()));
                },
            },

            add_suffix = &gtk::Button::from_icon_name("user-trash-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some("移除"),
                connect_clicked[sender, index] => move |_| {
                    let _ = sender.output(PendingRowOut::Remove(index.clone()));
                },
            },
        }
    }

    fn init_model(
        (item, source, icons): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let icon = OnlineIcon::new(40, 40, super::content_icon_name(item.summary.kind), 28);
        Self {
            item,
            icon,
            source,
            icons,
        }
    }

    fn init_widgets(
        &mut self,
        index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        if let Some(url) = self.item.summary.icon_url.clone() {
            let sender = sender.clone();
            spawn_icon_load(
                self.source.clone(),
                Arc::clone(&self.icons),
                url,
                move |icon| {
                    let _ = sender.input_sender().send(PendingRowMsg::Icon(icon));
                },
            );
        }
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            PendingRowMsg::Icon(icon) => self.icon.set_icon(icon.as_ref()),
        }
    }
}

pub(crate) struct ChooserInit {
    pub(crate) window: gtk::Window,
    pub(crate) title: String,
    pub(crate) providers: Arc<Providers>,
    pub(crate) project: dmcl_content::ProjectRef,
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
    pub(crate) recommendations_enabled: bool,
}

#[derive(Debug)]
pub(crate) enum ChooserOut {
    Chosen(Box<VersionSummary>),
    Closed,
}

#[derive(Debug)]
pub(crate) enum ChooserMsg {
    Closed,
    Chosen(Box<VersionSummary>),
}

struct VersionChooser {
    dialog: adw::Dialog,
    title: String,
    browser: Controller<VersionBrowser>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for VersionChooser {
    type Init = ChooserInit;
    type Input = ChooserMsg;
    type Output = ChooserOut;

    view! {
        adw::Dialog {
            set_title: &model.title,
            set_content_width: 640,
            set_content_height: 600,
            connect_closed[sender] => move |_| {
                sender.input(ChooserMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_margin_top: DIALOG_VERTICAL_PADDING,
                        set_margin_bottom: DIALOG_VERTICAL_PADDING,
                        set_margin_start: DIALOG_HORIZONTAL_PADDING,
                        set_margin_end: DIALOG_HORIZONTAL_PADDING,

                        #[local_ref]
                        browser_widget -> gtk::Stack {},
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
        let ChooserInit {
            window,
            title,
            providers,
            project,
            game_version,
            loader,
            recommendations_enabled,
        } = init;
        let browser = VersionBrowser::builder()
            .launch(VersionBrowserInit {
                providers,
                project,
                game_version,
                loader,
                recommendations_enabled,
            })
            .forward(sender.input_sender(), ChooserMsg::Chosen);
        let model = VersionChooser {
            dialog: root.clone(),
            title,
            browser,
        };
        let browser_widget = model.browser.widget().clone();
        let widgets = view_output!();
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ChooserMsg::Closed => {
                let _ = sender.output(ChooserOut::Closed);
            }
            ChooserMsg::Chosen(version) => {
                let _ = sender.output(ChooserOut::Chosen(version));
                self.dialog.close();
            }
        }
    }
}
