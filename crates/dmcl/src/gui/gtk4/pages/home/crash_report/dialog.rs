//! 崩溃日志对话框：读取并着色日志、显示分析结论、导出 zip。

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_crash_analysis::Finding;

use crate::gui::gtk4::{DIALOG_CHROME_SPACING, dialog_content};

use super::{CrashReport, LogLevel, analyze_log, classify_log_line, write_zip};

/// 没有捕获到日志时显示在日志区里的文字。
const NO_LOG: &str = "没有捕获到日志。";
/// 日志读取期间显示在日志区里的文字。
const LOADING_LOG: &str = "正在读取日志…";

/// 崩溃日志对话框的初始化快照。
pub(crate) struct CrashReportInit {
    pub(crate) report: CrashReport,
}

/// 对话框发给主页的输出。
#[derive(Debug)]
pub(crate) enum CrashReportOut {
    ExportFinished(Result<PathBuf, String>),
    /// 对话框已关闭，父组件可以释放控制器。
    Closed,
}

/// 对话框收到的消息。
#[derive(Debug)]
pub(crate) enum CrashReportMsg {
    /// 初始化后开始读取并分析日志。
    Load,
    /// 打开导出位置选择器。
    Export,
    /// 导出位置选择结束；取消时为空。
    ExportPickDone(Option<PathBuf>),
    /// 对话框关闭。
    Closed,
}

/// 对话框的后台命令结果。
#[derive(Debug)]
pub(crate) enum CrashReportCmd {
    LogLoaded {
        log: Option<String>,
        findings: Vec<Finding>,
    },
    ExportFinished(Result<PathBuf, String>),
}

/// 导出流程阶段；互斥阶段避免重复打开保存对话框或并发写 zip。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportState {
    Idle,
    Picking,
    Exporting,
}

/// 日志读取与分析的互斥阶段。
enum LogState {
    Loading,
    Loaded {
        log: Option<String>,
        findings: Vec<Finding>,
    },
}

/// 游戏异常退出的崩溃日志对话框。
pub(crate) struct CrashReportDialog {
    report: CrashReport,
    log: LogState,
    export: ExportState,
}

impl CrashReportDialog {
    fn title(&self) -> String {
        format!("{} 异常退出", self.report.instance)
    }

    fn findings(&self) -> &[Finding] {
        match &self.log {
            LogState::Loading => &[],
            LogState::Loaded { findings, .. } => findings,
        }
    }

    fn can_export(&self) -> bool {
        self.export == ExportState::Idle
    }

    fn has_findings(&self) -> bool {
        !self.findings().is_empty()
    }

    fn has_extra(&self) -> bool {
        self.findings().len() > 1
    }

    fn cause_text(&self) -> String {
        self.findings()
            .first()
            .map(|main| format!("可能原因：{}", main.cause))
            .unwrap_or_default()
    }

    fn advice_text(&self) -> String {
        self.findings()
            .first()
            .map(|main| format!("建议：{}", main.advice))
            .unwrap_or_default()
    }

    fn extra_text(&self) -> String {
        let count = self.findings().len();
        if count > 1 {
            format!("另有 {} 条可能原因", count - 1)
        } else {
            String::new()
        }
    }

    fn log_text(&self) -> &str {
        match &self.log {
            LogState::Loading => LOADING_LOG,
            LogState::Loaded {
                log: Some(text), ..
            } => text,
            LogState::Loaded { log: None, .. } => NO_LOG,
        }
    }
}

#[relm4::component(pub(crate))]
impl Component for CrashReportDialog {
    type Init = CrashReportInit;
    type Input = CrashReportMsg;
    type Output = CrashReportOut;
    type CommandOutput = CrashReportCmd;

    view! {
        adw::Dialog {
            set_title: model.title().as_str(),
            set_content_width: 760,
            set_content_height: 560,
            connect_closed[sender] => move |_| {
                sender.input(CrashReportMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &dialog_content(0) {
                    // 分析结论卡片；加载中或没有结论时隐藏。
                    append = &gtk::Box {
                        add_css_class: "card",
                        set_margin_bottom: 12,
                        #[watch]
                        set_visible: model.has_findings(),

                        gtk::Box {
                            set_orientation: gtk::Orientation::Vertical,
                            set_spacing: 4,
                            set_margin_top: 12,
                            set_margin_bottom: 12,
                            set_margin_start: 12,
                            set_margin_end: 12,

                            gtk::Label {
                                #[watch]
                                set_label: &model.cause_text(),
                                set_wrap: true,
                                set_xalign: 0.0,
                                set_selectable: true,
                            },

                            gtk::Label {
                                #[watch]
                                set_label: &model.advice_text(),
                                set_wrap: true,
                                set_xalign: 0.0,
                                set_selectable: true,
                                add_css_class: "dim-label",
                            },

                            gtk::Label {
                                #[watch]
                                set_label: &model.extra_text(),
                                #[watch]
                                set_visible: model.has_extra(),
                                set_wrap: true,
                                set_xalign: 0.0,
                                set_selectable: true,
                                add_css_class: "dim-label",
                            },
                        },
                    },

                    append = &gtk::ScrolledWindow {
                        set_hscrollbar_policy: gtk::PolicyType::Never,
                        set_vscrollbar_policy: gtk::PolicyType::Automatic,
                        set_vexpand: true,
                        set_hexpand: true,

                        #[name(log_view)]
                        gtk::TextView {
                            set_editable: false,
                            set_cursor_visible: false,
                            set_monospace: true,
                            set_wrap_mode: gtk::WrapMode::WordChar,
                            set_left_margin: 6,
                            set_right_margin: 6,
                        },
                    },

                    append = &gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_halign: gtk::Align::End,
                        set_margin_top: DIALOG_CHROME_SPACING,

                        gtk::Button {
                            set_label: "导出崩溃日志…",
                            set_tooltip_text: Some("把日志、崩溃报告和启动信息保存为 zip"),
                            add_css_class: "suggested-action",
                            #[watch]
                            set_sensitive: model.can_export(),
                            connect_clicked[sender] => move |_| {
                                sender.input(CrashReportMsg::Export);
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
        let CrashReportInit { report } = init;
        let model = CrashReportDialog {
            report,
            log: LogState::Loading,
            export: ExportState::Idle,
        };
        let widgets = view_output!();
        sender.input(CrashReportMsg::Load);
        let parent = relm4::main_adw_application().active_window();
        glib::idle_add_local_once(move || {
            root.present(parent.as_ref());
        });
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            CrashReportMsg::Load => {
                let report = self.report.clone();
                sender.spawn_oneshot_command(move || {
                    let game_dir = &report.launch.game_dir;
                    let (log, findings) =
                        analyze_log(report.log_path.as_deref(), game_dir, &report.exit);
                    CrashReportCmd::LogLoaded { log, findings }
                });
            }
            CrashReportMsg::Export => {
                if self.export != ExportState::Idle {
                    return;
                }
                self.export = ExportState::Picking;
                pick_export_path(&self.report, &sender);
            }
            CrashReportMsg::ExportPickDone(path) => {
                if self.export != ExportState::Picking {
                    return;
                }
                let Some(path) = path else {
                    self.export = ExportState::Idle;
                    return;
                };
                self.export = ExportState::Exporting;
                let report = self.report.clone();
                sender.spawn_oneshot_command(move || {
                    let result = write_zip(&report, &path)
                        .map(|()| path)
                        .map_err(|err| format!("{err:#}"));
                    CrashReportCmd::ExportFinished(result)
                });
            }
            CrashReportMsg::Closed => {
                let _ = sender.output(CrashReportOut::Closed);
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
            CrashReportCmd::LogLoaded { log, findings } => {
                self.log = LogState::Loaded { log, findings };
            }
            CrashReportCmd::ExportFinished(result) => {
                self.export = ExportState::Idle;
                let _ = sender.output(CrashReportOut::ExportFinished(result));
            }
        }
    }

    /// 文本缓冲区与 Pango 着色无法用视图属性声明，只能在视图更新后同步。
    fn post_view() {
        let buffer = widgets.log_view.buffer();
        let text = model.log_text();
        let start = buffer.start_iter();
        let end = buffer.end_iter();
        if buffer.text(&start, &end, false).as_str() == text {
            return;
        }
        buffer.set_text(text);
        apply_log_highlight(&buffer, text);

        // 等这一轮布局完成后再滚到最后，保证停在最新的一行。
        let log_view = widgets.log_view.clone();
        let Some(scroll) = log_view.parent().and_downcast::<gtk::ScrolledWindow>() else {
            return;
        };
        glib::idle_add_local_once(move || {
            let buffer = log_view.buffer();
            let mut end = buffer.end_iter();
            log_view.scroll_to_iter(&mut end, 0.0, false, 0.0, 0.0);
            let adjustment = scroll.vadjustment();
            adjustment.set_value(adjustment.upper());
        });
    }
}

/// 给完整日志着色：错误红色加粗，警告黄色，调试 / 跟踪灰色，其余用默认前景色。
fn apply_log_highlight(buffer: &gtk::TextBuffer, text: &str) {
    let dark = adw::StyleManager::default().is_dark();
    let table = buffer.tag_table();
    let error = log_tag(
        &table,
        "dmcl-log-error",
        if dark { "#ff7b72" } else { "#c01c28" },
        Some(700),
    );
    let warning = log_tag(
        &table,
        "dmcl-log-warning",
        if dark { "#f5c211" } else { "#9a6700" },
        None,
    );
    let muted = log_tag(
        &table,
        "dmcl-log-muted",
        if dark { "#9a9996" } else { "#77767b" },
        None,
    );

    let mut start = buffer.start_iter();
    for line in text.split_inclusive('\n') {
        let mut end = start;
        end.forward_chars(line.chars().count() as i32);
        match classify_log_line(line) {
            Some(LogLevel::Error) => buffer.apply_tag(&error, &start, &end),
            Some(LogLevel::Warning) => buffer.apply_tag(&warning, &start, &end),
            Some(LogLevel::Muted) => buffer.apply_tag(&muted, &start, &end),
            None => {}
        }
        start = end;
    }
}

fn log_tag(
    table: &gtk::TextTagTable,
    name: &str,
    color: &str,
    weight: Option<i32>,
) -> gtk::TextTag {
    if let Some(tag) = table.lookup(name) {
        tag.set_foreground(Some(color));
        tag.set_weight(weight.unwrap_or(400));
        return tag;
    }
    let tag = gtk::TextTag::new(Some(name));
    tag.set_foreground(Some(color));
    if let Some(weight) = weight {
        tag.set_weight(weight);
    }
    table.add(&tag);
    tag
}

/// 让用户选保存位置；结果通过克隆的消息发送者送回，对话框关闭后发送失败直接忽略。
fn pick_export_path(report: &CrashReport, sender: &ComponentSender<CrashReportDialog>) {
    let file_dialog = gtk::FileDialog::builder()
        .title("导出崩溃日志")
        .accept_label("保存")
        .initial_name(default_file_name(&report.instance))
        .build();
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Zip 压缩包"));
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    file_dialog.set_filters(Some(&filters));
    file_dialog.set_default_filter(Some(&filter));

    let parent = crate::gui::gtk4::app::main_window();
    let input = sender.input_sender().clone();
    file_dialog.save(parent.as_ref(), None::<&gio::Cancellable>, move |result| {
        let path = result.ok().and_then(|file| file.path()).map(|mut path| {
            if path.extension().is_none() {
                path.set_extension("zip");
            }
            path
        });
        let _ = input.send(CrashReportMsg::ExportPickDone(path));
    });
}

/// 默认文件名：`dacite-crash-<实例名>-<yyyyMMdd-HHmmss>.zip`。
fn default_file_name(instance: &str) -> String {
    let stamp = glib::DateTime::now_local()
        .and_then(|date| date.format("%Y%m%d-%H%M%S"))
        .map(|stamp| stamp.to_string())
        .unwrap_or_else(|_| {
            let seconds = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or_default();
            seconds.to_string()
        });
    let instance: String = instance
        .chars()
        .map(|ch| match ch {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            ch if ch.is_control() => '_',
            ch => ch,
        })
        .collect();
    format!("dacite-crash-{instance}-{stamp}.zip")
}
