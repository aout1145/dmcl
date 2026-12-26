//! 首选项里的「Java 管理」分类：列表、搜索、对话框与配置写入。

mod dialog;
mod row;
mod state;
#[cfg(test)]
mod tests;

use std::path::{Path, PathBuf};
use std::rc::Rc;

use dmcl_java::{JavaDetails, default_java_roots, find_java};
use dmcl_mcmeta::layout::absolute;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::prelude::*;

use crate::config::{
    Config, JavaInstallation, configs_from_details, invalid_java_paths, merge_javas, same_java_path,
};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};
use crate::gui::gtk4::pages::settings::common::{JavaProbeCache, details_title, drag_list};

use self::dialog::{JavaDialog, JavaDialogInit, JavaDialogOut};
use self::row::{JavaRow, JavaRowInit, JavaRowMsg, JavaRowOut};
use self::state::JavaDialogMode;

/// 搜索按钮的常态标题。
const SEARCH_TITLE: &str = "搜索已安装的 Java";

/// 搜索进行中的标题。
const SEARCHING_TITLE: &str = "正在搜索 Java…";

/// 搜索状态；互斥阶段用 enum 表达。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SearchState {
    Idle,
    Searching,
}

/// 「Java 管理」分类收到的消息。
#[derive(Debug)]
pub(super) enum JavaMsg {
    /// 页面显示出来了：重建列表并探测还没探测过的 Java。
    Shown,
    /// 页面隐藏了：停止发起新的探测。
    Hidden,
    /// 共享配置变了：重新读取 Java 表。
    ConfigChanged,
    /// 某个 Java 探测成功，记进本页缓存；不写配置。
    Probed {
        path: std::path::PathBuf,
        details: JavaDetails,
    },
    /// 打开添加 Java 的对话框。
    Add,
    /// 打开某个 Java 的编辑对话框。
    Edit(PathBuf),
    /// 请求删除某个 Java（先弹确认框）。
    Remove(PathBuf),
    /// 确认框里点了删除。
    RemoveConfirmed(PathBuf),
    /// 某个现有 Java 探测失败或版本不可用。
    Invalid(PathBuf),
    /// 请求移除所有失效条目（先弹确认框）。
    RemoveInvalid,
    /// 确认框里确认移除这些失效条目。
    RemoveInvalidConfirmed(Vec<PathBuf>),
    /// 拖动排序。
    MoveJava(drag_list::DragMove),
    /// 后台扫描本机 Java。
    Search,
    /// 添加 / 编辑对话框保存了结果。
    DialogSave {
        original: Option<PathBuf>,
        java: JavaInstallation,
        details: Option<JavaDetails>,
    },
    /// 添加 / 编辑对话框关闭了。
    DialogClosed,
}

/// 「Java 管理」分类的后台命令结果。
#[derive(Debug)]
pub(super) enum JavaPageCmd {
    /// 扫描结束：新发现的 Java 与探测失败的现有条目。
    SearchDone(SearchOutcome),
}

/// 一次搜索的结果。
#[derive(Debug)]
pub(super) struct SearchOutcome {
    found: Vec<JavaDetails>,
    /// 路径无法执行或版本不可用的现有条目路径。
    invalid: Vec<PathBuf>,
}

pub(super) struct JavaPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    /// 页面级提示：只有首选项可见时才显示。
    page_toast: PageToast,
    /// 每个 Java 一行；由配置顺序决定先后。
    javas: FactoryVecDeque<JavaRow>,
    /// 与游戏设置页共享的探测结果缓存。
    cache: Rc<JavaProbeCache>,
    /// 页面是否可见；不可见时不发起探测。
    visible: bool,
    search: SearchState,
    /// 最近一次搜索或探测发现的失效条目，按配置顺序保留其中仍存在的路径。
    invalid: Vec<PathBuf>,
    /// 当前打开的添加 / 编辑对话框；同一时间只允许一个。
    dialog: Option<Controller<JavaDialog>>,
}

/// 「Java 管理」分类的初始化参数。
pub(crate) struct JavaPageInit {
    pub shell: Rc<Shell>,
    pub cache: Rc<JavaProbeCache>,
}

#[relm4::component(pub(super))]
impl Component for JavaPage {
    type Init = JavaPageInit;
    type Input = JavaMsg;
    type Output = ();
    type CommandOutput = JavaPageCmd;

    view! {
        adw::PreferencesPage {
            #[local_ref]
            javas_group -> adw::PreferencesGroup {
                set_title: "Java 管理",
                set_description: Some("管理启动器可用的 Java。"),

                add = &adw::ButtonRow {
                    #[watch]
                    set_title: model.search_title(),
                    #[watch]
                    set_sensitive: model.can_search(),
                    set_start_icon_name: Some("system-search-symbolic"),
                    connect_activated[sender] => move |_| {
                        sender.input(JavaMsg::Search);
                    },
                },

                add = &adw::ButtonRow {
                    #[watch]
                    set_visible: model.has_invalid(),
                    #[watch]
                    set_sensitive: model.can_remove_invalid(),
                    #[watch]
                    set_title: &model.remove_invalid_title(),
                    set_start_icon_name: Some("user-trash-symbolic"),
                    add_css_class: "error",
                    connect_activated[sender] => move |_| {
                        sender.input(JavaMsg::RemoveInvalid);
                    },
                },
            },

            add = &adw::PreferencesGroup {
                add = &adw::ButtonRow {
                    set_title: "手动添加 Java",
                    set_start_icon_name: Some("list-add-symbolic"),
                    connect_activated[sender] => move |_| {
                        sender.input(JavaMsg::Add);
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
        let JavaPageInit { shell, cache } = init;
        let config = config_store::store().config();
        config.subscribe(sender.input_sender(), |_| JavaMsg::ConfigChanged);
        let group = adw::PreferencesGroup::new();
        let javas = FactoryVecDeque::builder().launch(group).forward(
            sender.input_sender(),
            |out| match out {
                JavaRowOut::Edit(path) => JavaMsg::Edit(path),
                JavaRowOut::Remove(path) => JavaMsg::Remove(path),
                JavaRowOut::Move(mv) => JavaMsg::MoveJava(mv),
                JavaRowOut::Probed { path, details } => JavaMsg::Probed { path, details },
                JavaRowOut::Invalid(path) => JavaMsg::Invalid(path),
            },
        );

        let mut model = JavaPage {
            config,
            shell,
            page_toast: PageToast::new(&root_widget),
            javas,
            cache,
            visible: false,
            search: SearchState::Idle,
            invalid: Vec::new(),
            dialog: None,
        };

        let input = sender.input_sender().clone();
        root_widget.connect_map(move |_| {
            let _ = input.send(JavaMsg::Shown);
        });
        let input = sender.input_sender().clone();
        root_widget.connect_unmap(move |_| {
            let _ = input.send(JavaMsg::Hidden);
        });

        let javas_group = model.javas.widget();
        let widgets = view_output!();
        model.reload();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        match message {
            JavaMsg::Shown => {
                self.visible = true;
                self.reload();
            }
            JavaMsg::Hidden => self.visible = false,
            JavaMsg::ConfigChanged => self.reload(),
            JavaMsg::Probed { path, details } => {
                self.cache.insert(path.clone(), details);
                self.clear_invalid(&path);
            }
            JavaMsg::Add => self.open_add_dialog(&sender),
            JavaMsg::Edit(path) => self.open_edit_dialog(&path, &sender),
            JavaMsg::Remove(path) => {
                let title = self.remove_title(&path);
                confirm_remove(path, title, sender.input_sender().clone());
            }
            JavaMsg::RemoveConfirmed(path) => {
                self.update_config(|config| config.remove_java(&path));
                self.clear_invalid(&path);
                self.reload();
            }
            JavaMsg::Invalid(path) => self.mark_invalid(path),
            JavaMsg::RemoveInvalid => {
                if !self.invalid.is_empty() {
                    confirm_remove_invalid(self.invalid.clone(), sender.input_sender().clone());
                }
            }
            JavaMsg::RemoveInvalidConfirmed(paths) => {
                let mut removed = 0;
                self.update_config(|config| {
                    removed = config.remove_java_paths(&paths);
                    Ok(())
                });
                for path in &paths {
                    self.clear_invalid(path);
                }
                self.reload();
                if removed > 0 {
                    self.shell
                        .page_toast(&self.page_toast, &format!("已移除 {removed} 个失效条目。"));
                }
            }
            JavaMsg::MoveJava(mv) => self.move_java(mv),
            JavaMsg::Search => self.search(&sender),
            JavaMsg::DialogSave {
                original,
                java,
                details,
            } => self.save_dialog(original, java, details),
            JavaMsg::DialogClosed => self.dialog = None,
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            JavaPageCmd::SearchDone(outcome) => {
                self.search = SearchState::Idle;
                self.finish_search(outcome);
            }
        }
    }
}

impl JavaPage {
    fn search_title(&self) -> &'static str {
        match self.search {
            SearchState::Idle => SEARCH_TITLE,
            SearchState::Searching => SEARCHING_TITLE,
        }
    }

    fn can_search(&self) -> bool {
        self.search == SearchState::Idle
    }

    fn has_invalid(&self) -> bool {
        !self.invalid.is_empty()
    }

    fn can_remove_invalid(&self) -> bool {
        !self.invalid.is_empty() && self.search == SearchState::Idle
    }

    fn remove_invalid_title(&self) -> String {
        format!("移除失效条目（{}）", self.invalid.len())
    }

    fn mark_invalid(&mut self, path: PathBuf) {
        if !self
            .invalid
            .iter()
            .any(|invalid| same_java_path(invalid, &path))
        {
            self.invalid.push(path);
        }
    }

    fn clear_invalid(&mut self, path: &Path) {
        self.invalid
            .retain(|invalid| !(invalid == path || same_java_path(invalid, path)));
    }

    fn open_add_dialog(&mut self, sender: &ComponentSender<Self>) {
        let init = JavaDialogInit {
            mode: JavaDialogMode::Add,
            java: None,
            details: None,
            javas: self.java_entries(),
        };
        self.open_dialog(init, sender);
    }

    fn open_edit_dialog(&mut self, path: &Path, sender: &ComponentSender<Self>) {
        let java = self.config.read().java.find(path).cloned();
        let Some(java) = java else {
            return;
        };
        let details = self.cache.get(&java.path);
        let init = JavaDialogInit {
            mode: JavaDialogMode::Edit(java.path.clone()),
            java: Some(java),
            details,
            javas: self.java_entries(),
        };
        self.open_dialog(init, sender);
    }

    fn open_dialog(&mut self, init: JavaDialogInit, sender: &ComponentSender<Self>) {
        if self.dialog.is_some() {
            return;
        }
        let dialog = JavaDialog::builder()
            .launch(init)
            .forward(sender.input_sender(), |out| match out {
                JavaDialogOut::Save {
                    original,
                    java,
                    details,
                } => JavaMsg::DialogSave {
                    original,
                    java,
                    details,
                },
                JavaDialogOut::Closed => JavaMsg::DialogClosed,
            });
        self.dialog = Some(dialog);
    }

    fn save_dialog(
        &mut self,
        original: Option<PathBuf>,
        java: JavaInstallation,
        details: Option<JavaDetails>,
    ) {
        let cached = details
            .as_ref()
            .map(|details| (absolute(&java.path), details.clone()));
        self.update_config(move |config| match &original {
            Some(old) => config.set_java(old, java),
            None => {
                if details.is_none() {
                    return Err(anyhow::anyhow!("缺少探测结果，无法添加 Java"));
                }
                config.java.add_installation(java)
            }
        });
        if let Some((path, details)) = cached {
            self.cache.insert(path, details);
        }
        self.reload();
    }

    /// 按共享配置重建行；配置顺序就是行的顺序。
    fn reload(&mut self) {
        let javas: Vec<JavaInstallation> = self.config.read().java.installations.clone();

        self.invalid.retain(|invalid| {
            javas
                .iter()
                .any(|java| invalid == &java.path || same_java_path(invalid, &java.path))
        });
        let paths: Vec<PathBuf> = javas.iter().map(|java| absolute(&java.path)).collect();
        self.cache.retain(&paths);

        let rows: Vec<JavaRowInit> = javas
            .into_iter()
            .map(|java| {
                let invalid = self
                    .invalid
                    .iter()
                    .any(|path| path == &java.path || same_java_path(path, &java.path));
                JavaRowInit {
                    details: self.cache.get(&java.path),
                    java,
                    invalid,
                }
            })
            .collect();
        {
            let mut guard = self.javas.guard();
            guard.clear();
            for row in rows {
                guard.push_back(row);
            }
        }

        // 页面可见时才探测；已经有结果的行走缓存，不会再执行 Java。
        if self.visible {
            for index in 0..self.javas.len() {
                self.javas.send(index, JavaRowMsg::Probe);
            }
        }
    }

    /// 删除确认框里用的标题。
    fn remove_title(&self, path: &Path) -> String {
        let config = self.config.read();
        let Some(java) = config.java.find(path) else {
            return path.display().to_string();
        };
        match self.cache.get(&java.path) {
            Some(details) => details_title(&details),
            None => format!("Java {}", java.major),
        }
    }

    /// 按拖动落点把源 Java 放到目标 Java 前或后。
    fn move_java(&mut self, mv: drag_list::DragMove) {
        let drag_list::DragMove {
            from,
            target,
            after,
        } = mv;
        if from == target {
            return;
        }

        let from_path = PathBuf::from(&from);
        let target_path = PathBuf::from(&target);
        let (from_index, target_index) = {
            let config = self.config.read();
            let Some(from_index) = config.java.find_index(&from_path) else {
                return;
            };
            let Some(target_index) = config.java.find_index(&target_path) else {
                return;
            };
            (from_index, target_index)
        };

        let to = drag_list::moved_index(from_index, target_index, after);
        if to == from_index {
            return;
        }

        self.update_config(|config| config.java.move_installation(&from_path, to));
        self.reload();
    }

    /// 当前 Java 列表，供对话框校验重复路径。
    fn java_entries(&self) -> Vec<JavaInstallation> {
        self.config.read().java.installations.clone()
    }

    /// 后台扫描本机 Java；扫描完再合并进配置。
    fn search(&mut self, sender: &ComponentSender<Self>) {
        if self.search != SearchState::Idle {
            return;
        }
        self.search = SearchState::Searching;
        let javas = self.config.read().java.installations.clone();
        let roots = default_java_roots();
        sender.oneshot_command(async move {
            let found = find_java(&roots).await;
            let invalid = invalid_java_paths(&javas).await;
            JavaPageCmd::SearchDone(SearchOutcome { found, invalid })
        });
    }

    /// 合并扫描结果，只标记探测失败的条目，不自动删除。
    fn finish_search(&mut self, outcome: SearchOutcome) {
        let SearchOutcome { found, invalid } = outcome;

        // 搜索已经执行过这些 Java，直接记进缓存，列表不用再探测一遍。
        for details in &found {
            self.cache
                .insert(absolute(&details.option.path), details.clone());
        }

        let count = found.len();
        let found = configs_from_details(found);
        let mut added = 0;
        self.update_config(|config| {
            added = merge_javas(&mut config.java.installations, &found);
            Ok(())
        });
        self.invalid = invalid;
        self.reload();

        let text = search_message(count, added, self.invalid.len());
        self.shell.page_toast(&self.page_toast, &text);
    }

    /// 改配置并异步落盘；失败时在页面上提示。
    fn update_config(&self, f: impl FnOnce(&mut Config) -> anyhow::Result<()>) {
        let mut error = None;
        let shell = self.shell.clone();
        let page_toast = self.page_toast.clone();
        config_store::store().update(
            |config| {
                if let Err(err) = f(config) {
                    error = Some(err);
                }
            },
            move |err| shell.page_toast(&page_toast, &format!("保存配置失败：{err:#}")),
        );
        if let Some(err) = error {
            self.shell
                .page_toast(&self.page_toast, &format!("无法修改 Java：{err:#}"));
        }
    }
}

/// 搜索完成后的提示文案。
fn search_message(found: usize, added: usize, invalid: usize) -> String {
    match (found, added, invalid) {
        (0, _, 0) => "没有找到已安装的 Java。".to_string(),
        (0, _, invalid) => format!("没有找到已安装的 Java，{invalid} 个配置条目失效。"),
        (found, added, 0) => format!("找到 {found} 个 Java，新增 {added} 个。"),
        (found, added, invalid) => {
            format!("找到 {found} 个 Java，新增 {added} 个，{invalid} 个配置条目失效。")
        }
    }
}

/// 移除全部失效条目前的确认框。
fn confirm_remove_invalid(paths: Vec<PathBuf>, input: relm4::Sender<JavaMsg>) {
    let title = format!("移除 {} 个失效条目？", paths.len());
    let body = "这些 Java 当前无法执行或版本不可用。移除只删除配置条目，不删除磁盘上的文件；如果启动或安装 Java 当前指向它们，将改为自动选择。";
    let dialog = adw::AlertDialog::new(Some(&title), Some(body));
    dialog.add_response("cancel", "取消");
    dialog.add_response("remove", "移除");
    dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    dialog.connect_response(None, move |_, response| {
        if response == "remove" {
            let _ = input.send(JavaMsg::RemoveInvalidConfirmed(paths.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}

/// 删除前的确认框；`title` 是行上显示的类型与版本。
fn confirm_remove(path: PathBuf, title: String, input: relm4::Sender<JavaMsg>) {
    let title = format!("删除「{title}」？");
    let dialog = adw::AlertDialog::new(Some(&title), None);
    dialog.set_heading_use_markup(false);
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            let _ = input.send(JavaMsg::RemoveConfirmed(path.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}
