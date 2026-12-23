//! 首选项里的「Java 管理」分类：列表、搜索、对话框与配置写入。

mod dialog;
mod row;
mod state;
#[cfg(test)]
mod tests;

use std::rc::Rc;

use dmcl_java::{JavaDetails, default_java_roots, find_java};
use dmcl_mcmeta::layout::absolute;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::prelude::*;

use crate::config::{
    Config, JavaConfig, configs_from_details, invalid_java_names, merge_javas, unique_java_name,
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
    Edit(String),
    /// 请求删除某个 Java（先弹确认框）。
    Remove(String),
    /// 确认框里点了删除。
    RemoveConfirmed(String),
    /// 拖动排序。
    MoveJava(drag_list::DragMove),
    /// 后台扫描本机 Java。
    Search,
    /// 添加 / 编辑对话框保存了结果。
    DialogSave {
        original: Option<String>,
        java: JavaConfig,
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
    /// 路径无法执行或版本不可用的现有条目名。
    invalid: Vec<String>,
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
        let group = adw::PreferencesGroup::new();
        let javas = FactoryVecDeque::builder().launch(group).forward(
            sender.input_sender(),
            |out| match out {
                JavaRowOut::Edit(name) => JavaMsg::Edit(name),
                JavaRowOut::Remove(name) => JavaMsg::Remove(name),
                JavaRowOut::Move(mv) => JavaMsg::MoveJava(mv),
                JavaRowOut::Probed { path, details } => JavaMsg::Probed { path, details },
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
                self.cache.insert(path, details);
            }
            JavaMsg::Add => self.open_add_dialog(&sender),
            JavaMsg::Edit(name) => self.open_edit_dialog(&name, &sender),
            JavaMsg::Remove(name) => {
                let title = self.remove_title(&name);
                confirm_remove(name, title, sender.input_sender().clone());
            }
            JavaMsg::RemoveConfirmed(name) => {
                self.update_config(|config| config.remove_java(&name));
                self.reload();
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

    fn open_add_dialog(&mut self, sender: &ComponentSender<Self>) {
        let init = JavaDialogInit {
            mode: JavaDialogMode::Add,
            java: None,
            details: None,
            javas: self.java_entries(),
        };
        self.open_dialog(init, sender);
    }

    fn open_edit_dialog(&mut self, name: &str, sender: &ComponentSender<Self>) {
        let java = self.config.read().javas.get(name).cloned();
        let Some(java) = java else {
            return;
        };
        let details = self.cache.get(&java.path);
        let init = JavaDialogInit {
            mode: JavaDialogMode::Edit(name.to_string()),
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
        original: Option<String>,
        java: JavaConfig,
        details: Option<JavaDetails>,
    ) {
        let cached = details
            .as_ref()
            .map(|details| (absolute(&java.path), details.clone()));
        self.update_config(move |config| match &original {
            Some(old) => config.set_java(old, java),
            None => {
                let details =
                    details.ok_or_else(|| anyhow::anyhow!("缺少探测结果，无法添加 Java"))?;
                let name = unique_java_name(&config.javas, &details);
                config.add_java(&name, java)
            }
        });
        if let Some((path, details)) = cached {
            self.cache.insert(path, details);
        }
        self.reload();
    }

    /// 按共享配置重建行；配置顺序就是行的顺序。
    fn reload(&mut self) {
        let javas: Vec<(String, JavaConfig)> = {
            let config = self.config.read();
            config
                .javas
                .iter()
                .map(|(name, java)| (name.clone(), java.clone()))
                .collect()
        };

        let paths: Vec<std::path::PathBuf> =
            javas.iter().map(|(_, java)| absolute(&java.path)).collect();
        self.cache.retain(&paths);

        {
            let mut guard = self.javas.guard();
            guard.clear();
            for (name, java) in javas {
                let details = self.cache.get(&java.path);
                guard.push_back(JavaRowInit {
                    name,
                    java,
                    details,
                });
            }
        }

        // 页面可见时才探测；已经有结果的行走缓存，不会再执行 Java。
        if self.visible {
            for index in 0..self.javas.len() {
                self.javas.send(index, JavaRowMsg::Probe);
            }
        }
    }

    /// 删除确认框里用的标题；名字是内部键，不直接展示。
    fn remove_title(&self, name: &str) -> String {
        let config = self.config.read();
        let Some(java) = config.javas.get(name) else {
            return name.to_string();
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

        let (from_index, target_index) = {
            let config = self.config.read();
            let Some(from_index) = config.javas.get_index_of(&from) else {
                return;
            };
            let Some(target_index) = config.javas.get_index_of(&target) else {
                return;
            };
            (from_index, target_index)
        };

        let to = drag_list::moved_index(from_index, target_index, after);
        if to == from_index {
            return;
        }

        self.update_config(|config| config.move_java(&from, to));
        self.reload();
    }

    /// 当前 Java 表，供对话框校验重复路径。
    fn java_entries(&self) -> Vec<(String, JavaConfig)> {
        self.config
            .read()
            .javas
            .iter()
            .map(|(name, java)| (name.clone(), java.clone()))
            .collect()
    }

    /// 后台扫描本机 Java；扫描完再合并进配置。
    fn search(&mut self, sender: &ComponentSender<Self>) {
        if self.search != SearchState::Idle {
            return;
        }
        self.search = SearchState::Searching;
        let javas = self.config.read().javas.clone();
        let roots = default_java_roots();
        sender.oneshot_command(async move {
            let found = find_java(&roots).await;
            let invalid = invalid_java_names(&javas).await;
            JavaPageCmd::SearchDone(SearchOutcome { found, invalid })
        });
    }

    /// 合并扫描结果，删除探测失败的条目，并提示各计数。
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
        let mut removed = 0;
        self.update_config(|config| {
            added = merge_javas(&mut config.javas, &found);
            removed = config.remove_javas(&invalid);
            Ok(())
        });
        self.reload();

        let text = match (count, removed) {
            (0, 0) => "没有找到已安装的 Java。".to_string(),
            (0, removed) => format!("没有找到已安装的 Java，移除 {removed} 个失效条目。"),
            (count, 0) => format!("找到 {count} 个 Java，新增 {added} 个。"),
            (count, removed) => {
                format!("找到 {count} 个 Java，新增 {added} 个，移除 {removed} 个失效条目。")
            }
        };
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

/// 删除前的确认框；`title` 是行上显示的类型与版本。
fn confirm_remove(name: String, title: String, input: relm4::Sender<JavaMsg>) {
    let title = format!("删除「{title}」？");
    let dialog = adw::AlertDialog::new(Some(&title), None);
    dialog.add_response("cancel", "取消");
    dialog.add_response("delete", "删除");
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some("cancel"));
    dialog.set_close_response("cancel");

    dialog.connect_response(None, move |_, response| {
        if response == "delete" {
            let _ = input.send(JavaMsg::RemoveConfirmed(name.clone()));
        }
    });

    let parent = relm4::main_adw_application().active_window();
    dialog.present(parent.as_ref());
}
