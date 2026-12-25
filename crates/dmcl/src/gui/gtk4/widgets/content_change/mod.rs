//! 统一的“内容更改确认”对话框：由当前状态与需求依赖图的差异派生界面。

mod actions;
mod chooser;
mod derive;
mod removal;
mod rows;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{ApplyPlan, ChangeContext, ChangeRoot, ChangeSession};
use dmcl_game::{InstanceLock, VersionRef};
use dmcl_mirror::Source;

use crate::gui::gtk4::widgets::online_icon::IconCache;
use crate::gui::gtk4::{
    DIALOG_CHROME_SPACING, DIALOG_PADDING, dialog_scroll_content, set_dialog_bottom_margins,
};
use actions::{EditAction, run_edit};
use chooser::{ChooserOut, VersionChooser};
use derive::derive_rows;
use removal::{RemovalOut, RemoveDialog};
use rows::{AddRow, AddRowOut, NodeRow, NodeRowOut};

/// 取消确认框里的独立卡片样式：不用 `boxed-list`，避免滚动容器里露出四角深色阴影。
pub(crate) const CSS: &str = "\
.dmcl-content-change-scroll, .dmcl-content-change-scroll > viewport { background: none; }
.dmcl-content-change-card {
    background-color: @card_bg_color;
    color: @card_fg_color;
    border-radius: 12px;
}";

pub(crate) struct ChangeDialogInit {
    pub(crate) window: gtk::Window,
    pub(crate) title: String,
    pub(crate) reference: VersionRef,
    pub(crate) context: ChangeContext,
    pub(crate) roots: Vec<ChangeRoot>,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum ChangeDialogOut {
    Submit {
        session: Box<ChangeSession>,
        plan: ApplyPlan,
    },
    Closed,
}

#[derive(Debug)]
pub(crate) enum ChangeDialogMsg {
    Open,
    Retry,
    Closed,
    Confirm,
    Cancel,
    NodeRow(NodeRowOut),
    AddRow(AddRowOut),
    ChooserOut(ChooserOut),
    RemovalOut(RemovalOut),
}

#[derive(Debug)]
pub(crate) enum ChangeDialogCmd {
    LockAcquired {
        id: u64,
    },
    Opened {
        id: u64,
        result: Result<Box<ChangeSession>, String>,
    },
    Edited {
        id: u64,
        result: Result<Box<ChangeSession>, String>,
    },
}

#[derive(Clone)]
enum RetryAction {
    Open,
    Edit(EditAction),
}

enum Phase {
    Loading,
    Ready,
    Failed(String),
}

pub(crate) struct ChangeDialog {
    window: gtk::Window,
    title: String,
    reference: VersionRef,
    context: ChangeContext,
    roots: Vec<ChangeRoot>,
    source: Source,
    icons: IconCache,
    session: Option<Box<ChangeSession>>,
    phase: Phase,
    busy: bool,
    waiting_for_lock: bool,
    generation: u64,
    retry: Option<RetryAction>,
    conflict_error: Option<String>,
    has_changes: bool,
    has_rows: bool,
    optional_has_unavailable: bool,
    warnings_text: Option<String>,
    change_rows: FactoryVecDeque<NodeRow>,
    installed_rows: FactoryVecDeque<AddRow>,
    missing_rows: FactoryVecDeque<AddRow>,
    optional_rows: FactoryVecDeque<AddRow>,
    chooser: Option<Controller<VersionChooser>>,
    editing_slug: Option<String>,
    removal: Option<Controller<RemoveDialog>>,
    removing_slug: Option<String>,
}

impl ChangeDialog {
    fn fresh_token(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn start_open(&mut self, sender: &ComponentSender<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.waiting_for_lock = true;
        self.phase = Phase::Loading;
        self.retry = Some(RetryAction::Open);
        self.conflict_error = None;
        let id = self.fresh_token();
        let reference = self.reference.clone();
        let context = self.context.clone();
        let roots = self.roots.clone();
        sender.command(move |out, shutdown| async move {
            let run = async {
                let _lock = InstanceLock::acquire(&reference).await;
                let _ = out.send(ChangeDialogCmd::LockAcquired { id });
                let result = ChangeSession::open(context, roots)
                    .await
                    .map(Box::new)
                    .map_err(|err| format!("{err:#}"));
                let _ = out.send(ChangeDialogCmd::Opened { id, result });
            };
            tokio::select! {
                _ = shutdown.wait() => {}
                _ = run => {}
            }
        });
    }

    fn start_edit(&mut self, action: EditAction, sender: &ComponentSender<Self>) {
        let Some(session) = self.session.clone() else {
            return;
        };
        if self.busy {
            return;
        }
        self.busy = true;
        self.waiting_for_lock = true;
        self.phase = Phase::Ready;
        self.conflict_error = None;
        self.retry = Some(RetryAction::Edit(action.clone()));
        let id = self.fresh_token();
        let reference = self.reference.clone();
        sender.command(move |out, shutdown| async move {
            let run = async {
                let _lock = InstanceLock::acquire(&reference).await;
                let _ = out.send(ChangeDialogCmd::LockAcquired { id });
                let mut session = session;
                let result = run_edit(&mut session, action)
                    .await
                    .map(|()| session)
                    .map_err(|err| format!("{err:#}"));
                let _ = out.send(ChangeDialogCmd::Edited { id, result });
            };
            tokio::select! {
                _ = shutdown.wait() => {}
                _ = run => {}
            }
        });
    }

    fn stack_page(&self) -> &'static str {
        if matches!(self.phase, Phase::Failed(_)) {
            "failed"
        } else if self.session.is_none() {
            "loading"
        } else if !self.has_rows && self.warnings_text.is_none() {
            "empty"
        } else {
            "content"
        }
    }

    fn has_action_bar(&self) -> bool {
        matches!(self.stack_page(), "content" | "empty")
    }

    fn optional_description(&self) -> &'static str {
        if self.optional_has_unavailable {
            "默认不安装；无兼容版本的条目无法添加"
        } else {
            "默认不安装，可点击一并安装或升级"
        }
    }

    fn loading_label(&self) -> &'static str {
        if self.waiting_for_lock {
            "正在获取实例锁…"
        } else {
            "正在解析依赖…"
        }
    }

    fn failure_markup(&self) -> Option<String> {
        match &self.phase {
            Phase::Failed(err) => Some(glib::markup_escape_text(err).to_string()),
            _ => None,
        }
    }

    fn can_confirm(&self) -> bool {
        matches!(self.phase, Phase::Ready)
            && !self.busy
            && self.has_changes
            && self.conflict_error.is_none()
            && self.session.is_some()
    }

    fn can_edit(&self) -> bool {
        matches!(self.phase, Phase::Ready) && !self.busy && self.session.is_some()
    }

    fn finish_loading(&mut self, result: Result<Box<ChangeSession>, String>) {
        self.busy = false;
        self.waiting_for_lock = false;
        match result {
            Ok(session) => {
                self.session = Some(session);
                self.phase = Phase::Ready;
                self.retry = None;
                self.conflict_error = None;
                self.sync_rows();
            }
            Err(err) => {
                self.phase = Phase::Failed(err);
            }
        }
    }

    fn sync_rows(&mut self) {
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let snapshot = derive_rows(
            session,
            crate::gui::gtk4::pages::download::content::content_icon_name(self.context.kind),
            &self.source,
            &self.icons,
        );
        self.warnings_text = snapshot.warnings_text;
        self.has_changes = snapshot.has_changes;
        self.has_rows = !snapshot.changed.is_empty()
            || !snapshot.installed.is_empty()
            || !snapshot.missing.is_empty()
            || !snapshot.optional.is_empty();
        self.optional_has_unavailable = snapshot.optional_has_unavailable;
        {
            let mut guard = self.change_rows.guard();
            guard.clear();
            for init in snapshot.changed {
                guard.push_back(init);
            }
        }
        {
            let mut guard = self.installed_rows.guard();
            guard.clear();
            for init in snapshot.installed {
                guard.push_back(init);
            }
        }
        {
            let mut guard = self.missing_rows.guard();
            guard.clear();
            for init in snapshot.missing {
                guard.push_back(init);
            }
        }
        {
            let mut guard = self.optional_rows.guard();
            guard.clear();
            for init in snapshot.optional {
                guard.push_back(init);
            }
        }
    }
}

fn open_uri(uri: &str) {
    let launcher = gtk::UriLauncher::new(uri);
    launcher.launch(
        relm4::main_adw_application().active_window().as_ref(),
        None::<&gtk::gio::Cancellable>,
        |_| {},
    );
}

#[relm4::component(pub(crate))]
impl Component for ChangeDialog {
    type Init = ChangeDialogInit;
    type Input = ChangeDialogMsg;
    type Output = ChangeDialogOut;
    type CommandOutput = ChangeDialogCmd;

    view! {
        adw::Dialog {
            set_title: &model.title,
            set_content_width: 720,
            set_content_height: 680,
            connect_closed[sender] => move |_| {
                sender.input(ChangeDialogMsg::Closed);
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
                            set_vexpand: true,

                            adw::Spinner {
                                set_valign: gtk::Align::Center,
                            },

                            gtk::Label {
                                add_css_class: "dim-label",
                                #[watch]
                                set_label: model.loading_label(),
                            },
                        },

                        add_named[Some("failed")] = &adw::StatusPage {
                            set_icon_name: Some("dialog-error-symbolic"),
                            set_title: "加载失败",
                            #[watch]
                            set_description: model.failure_markup().as_deref(),

                            #[wrap(Some)]
                            set_child = &gtk::Box {
                                set_orientation: gtk::Orientation::Horizontal,
                                set_spacing: 8,
                                set_halign: gtk::Align::Center,

                                gtk::Button::with_label("重试") {
                                    add_css_class: "suggested-action",
                                    connect_clicked[sender] => move |_| {
                                        sender.input(ChangeDialogMsg::Retry);
                                    },
                                },

                                gtk::Button::with_label("关闭") {
                                    connect_clicked[sender] => move |_| {
                                        sender.input(ChangeDialogMsg::Cancel);
                                    },
                                },
                            },
                        },

                        add_named[Some("empty")] = &adw::StatusPage {
                            set_icon_name: Some("object-select-symbolic"),
                            set_title: "没有需要更改的内容",
                        },

                        add_named[Some("content")] = &gtk::ScrolledWindow {
                            set_vexpand: true,
                            set_hscrollbar_policy: gtk::PolicyType::Never,
                            #[watch]
                            set_sensitive: !model.busy,

                            dialog_scroll_content(18) {
                                adw::PreferencesGroup {
                                    #[watch]
                                    set_visible: model.warnings_text.is_some(),

                                    add = &adw::ActionRow {
                                        set_use_markup: false,
                                        set_title: "该内容与当前实例不兼容，自动依赖解析已禁用",
                                        #[watch]
                                        set_subtitle: model.warnings_text.as_deref().unwrap_or_default(),
                                        set_subtitle_lines: 0,

                                        add_prefix = &gtk::Image {
                                            set_icon_name: Some("dialog-warning-symbolic"),
                                            set_valign: gtk::Align::Center,
                                            add_css_class: "warning",
                                        },
                                    },
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    #[watch]
                                    set_visible: !model.change_rows.is_empty(),

                                    #[local_ref]
                                    change_group -> adw::PreferencesGroup {
                                        set_title: "将更改",
                                    },
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    #[watch]
                                    set_visible: !model.installed_rows.is_empty(),

                                    #[local_ref]
                                    installed_group -> adw::PreferencesGroup {
                                        set_title: "已安装的依赖",
                                        set_description: Some("已安装但默认未选择升级的必需依赖，可点击添加"),
                                    },
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    #[watch]
                                    set_visible: !model.missing_rows.is_empty(),

                                    #[local_ref]
                                    missing_group -> adw::PreferencesGroup {
                                        set_title: "已移除或缺失的必需依赖",
                                    },
                                },

                                gtk::Box {
                                    set_orientation: gtk::Orientation::Vertical,
                                    #[watch]
                                    set_visible: !model.optional_rows.is_empty(),

                                    #[local_ref]
                                    optional_group -> adw::PreferencesGroup {
                                        set_title: "可选",
                                        #[watch]
                                        set_description: Some(model.optional_description()),
                                    },
                                },
                            },
                        },

                        #[watch]
                        set_visible_child_name: model.stack_page(),
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_margin_top: DIALOG_CHROME_SPACING,
                        set_margin_start: DIALOG_PADDING,
                        set_margin_end: DIALOG_PADDING,
                        #[watch]
                        set_visible: model.conflict_error.is_some(),

                        adw::PreferencesGroup {
                            add = &adw::ActionRow {
                                set_use_markup: false,
                                set_title: "无法应用更改",
                                #[watch]
                                set_subtitle: model.conflict_error.as_deref().unwrap_or_default(),
                                set_subtitle_lines: 0,

                                add_prefix = &gtk::Image {
                                    set_icon_name: Some("dialog-warning-symbolic"),
                                    set_valign: gtk::Align::Center,
                                    add_css_class: "warning",
                                },
                            },
                        },
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_halign: gtk::Align::Center,
                        set_margin_top: 6,
                        #[watch]
                        set_visible: model.busy && model.session.is_some(),

                        adw::Spinner {
                            set_valign: gtk::Align::Center,
                        },

                        gtk::Label {
                            add_css_class: "dim-label",
                            #[watch]
                            set_label: model.loading_label(),
                        },
                    },
                },

                add_bottom_bar: actions = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 8,
                    set_margin_top: 6,
                    #[watch]
                    set_visible: model.has_action_bar(),

                    gtk::Label {
                        add_css_class: "dim-label",
                        #[watch]
                        set_visible: !model.has_changes && model.stack_page() != "empty",
                        set_label: "没有需要更改的内容",
                    },

                    gtk::Box {
                        set_hexpand: true,
                    },

                    gtk::Button::with_label("取消") {
                        #[watch]
                        set_label: if model.stack_page() == "empty" { "关闭" } else { "取消" },
                        connect_clicked[sender] => move |_| {
                            sender.input(ChangeDialogMsg::Cancel);
                        },
                    },

                    gtk::Button::with_label("应用更改") {
                        add_css_class: "suggested-action",
                        #[watch]
                        set_visible: model.stack_page() != "empty",
                        #[watch]
                        set_sensitive: model.can_confirm(),
                        connect_clicked[sender] => move |_| {
                            sender.input(ChangeDialogMsg::Confirm);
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
        let ChangeDialogInit {
            window,
            title,
            reference,
            context,
            roots,
            source,
            icons,
        } = init;
        let change_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .forward(sender.input_sender(), ChangeDialogMsg::NodeRow);
        let installed_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .forward(sender.input_sender(), ChangeDialogMsg::AddRow);
        let missing_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .forward(sender.input_sender(), ChangeDialogMsg::AddRow);
        let optional_rows = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::new())
            .forward(sender.input_sender(), ChangeDialogMsg::AddRow);
        let model = Self {
            window: window.clone(),
            title,
            reference,
            context,
            roots,
            source,
            icons,
            session: None,
            phase: Phase::Loading,
            busy: false,
            waiting_for_lock: false,
            generation: 0,
            retry: Some(RetryAction::Open),
            conflict_error: None,
            has_changes: false,
            has_rows: false,
            optional_has_unavailable: false,
            warnings_text: None,
            change_rows,
            installed_rows,
            missing_rows,
            optional_rows,
            chooser: None,
            editing_slug: None,
            removal: None,
            removing_slug: None,
        };
        let change_group = model.change_rows.widget().clone();
        let installed_group = model.installed_rows.widget().clone();
        let missing_group = model.missing_rows.widget().clone();
        let optional_group = model.optional_rows.widget().clone();
        let widgets = view_output!();
        set_dialog_bottom_margins(&widgets.actions);
        let input = sender.input_sender().clone();
        let dialog = root;
        glib::idle_add_local_once(move || {
            let _ = input.send(ChangeDialogMsg::Open);
            dialog.present(Some(&window));
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, root: &Self::Root) {
        match message {
            ChangeDialogMsg::Open => {
                if self.session.is_none() {
                    self.start_open(&sender);
                }
            }
            ChangeDialogMsg::Retry => match self.retry.clone() {
                Some(RetryAction::Open) => self.start_open(&sender),
                Some(RetryAction::Edit(action)) => self.start_edit(action, &sender),
                None => self.start_open(&sender),
            },
            ChangeDialogMsg::NodeRow(out) => {
                if !self.can_edit() {
                    return;
                }
                match out {
                    NodeRowOut::Open(url) => open_uri(&url),
                    NodeRowOut::Edit(slug) => self.open_chooser(&slug, &sender),
                    NodeRowOut::Remove(slug) => self.request_remove(&slug, &sender),
                }
            }
            ChangeDialogMsg::AddRow(out) => {
                if !self.can_edit() {
                    return;
                }
                match out {
                    AddRowOut::Open(url) => open_uri(&url),
                    AddRowOut::Add(action) => match action {
                        derive::AddRowAction::Dependency(relation) => {
                            self.start_edit(EditAction::AddDependency(*relation), &sender);
                        }
                        derive::AddRowAction::Candidate {
                            project,
                            version_id,
                        } => {
                            self.start_edit(
                                EditAction::AddCandidate {
                                    project,
                                    version_id,
                                },
                                &sender,
                            );
                        }
                    },
                }
            }
            ChangeDialogMsg::ChooserOut(out) => self.handle_chooser_out(out, &sender),
            ChangeDialogMsg::RemovalOut(out) => self.handle_removal_out(out, &sender),
            ChangeDialogMsg::Confirm => {
                if !self.can_confirm() {
                    return;
                }
                let Some(session) = self.session.as_ref() else {
                    return;
                };
                match ApplyPlan::build(
                    session.current(),
                    session.graph(),
                    &self.context.install_dir,
                ) {
                    Ok(plan) => {
                        if plan.is_empty() {
                            self.conflict_error = Some("没有需要更改的内容".to_string());
                            return;
                        }
                        let _ = sender.output(ChangeDialogOut::Submit {
                            session: session.clone(),
                            plan,
                        });
                        root.close();
                    }
                    Err(err) => {
                        self.conflict_error = Some(format!("{err:#}"));
                    }
                }
            }
            ChangeDialogMsg::Cancel => {
                root.close();
            }
            ChangeDialogMsg::Closed => {
                let _ = sender.output(ChangeDialogOut::Closed);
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
            ChangeDialogCmd::LockAcquired { id } => {
                if id == self.generation {
                    self.waiting_for_lock = false;
                }
            }
            ChangeDialogCmd::Opened { id, result } | ChangeDialogCmd::Edited { id, result } => {
                if id == self.generation {
                    self.finish_loading(result);
                }
            }
        }
    }
}
