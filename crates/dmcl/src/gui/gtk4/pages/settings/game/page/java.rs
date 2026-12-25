//! Java 分组：默认 Java 选择与后台探测调度。
//!
//! 探测命令由页面完整组件的 `CommandOutput` 执行；这里只负责返回需要探测的目录路径，
//! 并把结果写回共享的 [`JavaChoices`]。

use std::path::{Path, PathBuf};
use std::rc::Rc;

use dmcl_java::JavaDetails;
use relm4::adw;

use crate::config::{Config, JavaChoice, LaunchConfig, configured_java, same_java_path};
use crate::gui::gtk4::pages::settings::common::{
    ChoiceRowOut, JavaChoices, JavaEntry, JavaProbeCache, java_label,
};

use super::GameOptionsMsg;

pub(super) struct JavaGroup {
    list: JavaChoices,
    /// 当前选中的下标；0 是「自动选择」。
    pub(super) index: u32,
    /// 实例版本需要的 Java 大版本；`None` 表示读不出来。
    required_major: Option<u32>,
    /// 是否已经拿到实例版本的 Java 要求；没拿到之前不显示失败文案。
    major_resolved: bool,
    allow_inherit: bool,
}

impl JavaGroup {
    pub(super) fn new(
        expander: &adw::ExpanderRow,
        cache: Rc<JavaProbeCache>,
        input: &relm4::Sender<GameOptionsMsg>,
        required_major: Option<u32>,
        allow_inherit: bool,
    ) -> Self {
        let list = JavaChoices::new(expander, cache, input, |out| match out {
            ChoiceRowOut::Selected(index) => GameOptionsMsg::JavaSelected(index),
        });
        Self {
            list,
            index: 0,
            required_major,
            major_resolved: !allow_inherit || required_major.is_some(),
            allow_inherit,
        }
    }

    /// 读取全局 Java 表与探测缓存，按当前配置定位选中项并重建选择行。
    pub(super) fn reload(&mut self, config: &Config, launch: &LaunchConfig) {
        self.list.reload(config, "");
        self.index = self.list.index_for_choice(&launch.java);
    }

    /// 同步对勾与「自动选择」的小字。
    pub(super) fn sync(&self, config: &Config, inherited: bool) {
        self.list.sync(self.index, !inherited);
        let auto = self.auto_subtitle(config);
        self.list.set_auto_subtitle(auto);
    }

    pub(super) fn refresh_index(&mut self, launch: &LaunchConfig) {
        self.index = self.list.index_for_choice(&launch.java);
    }

    pub(super) fn label_of(&self, choice: &JavaChoice) -> String {
        self.list.label_of(choice)
    }

    pub(super) fn len(&self) -> usize {
        self.list.javas().len()
    }

    /// 选中 Java：返回新的 `JavaChoice`；没有变化时返回 `None`。
    pub(super) fn select(&mut self, index: u32, inherited: bool) -> Option<JavaChoice> {
        if index as usize > self.len() {
            return None;
        }
        if index == self.index && !inherited {
            return None;
        }
        self.index = index;
        Some(self.list.choice_for_index(index))
    }

    pub(super) fn set_visible(&mut self, visible: bool) {
        self.list.set_visible(visible);
    }

    /// 实例版本要求的 Java 大版本读出来了。
    pub(super) fn set_required_major(&mut self, required: Option<u32>) {
        self.required_major = required;
        self.major_resolved = true;
    }

    /// 返回可见时需要探测的 Java 目录路径。
    pub(super) fn probe_missing(&mut self) -> Vec<PathBuf> {
        self.list.probe_missing()
    }

    /// 某个 Java 探测结束：写入缓存并刷新对应的选择行。
    pub(super) fn apply_probe(&mut self, path: &Path, result: Result<JavaDetails, String>) {
        self.list.apply_probe(path, result);
    }

    /// 「自动选择」行的小字：实例实际会选中的 Java。
    fn auto_subtitle(&self, config: &Config) -> String {
        if !self.allow_inherit || !self.major_resolved {
            return String::new();
        }
        let Some(required_major) = self.required_major else {
            return "无法确定所需 Java 版本".to_string();
        };
        let Some(java) = configured_java(required_major, &config.java.installations) else {
            return "配置中没有可用的 Java".to_string();
        };
        let entries: &[JavaEntry] = self.list.javas();
        entries
            .iter()
            .find(|entry| same_java_path(&dmcl_java::executable(&entry.java.path), &java.path))
            .map(java_label)
            .unwrap_or_else(|| format!("Java {}（{}）", java.major, java.arch.name()))
    }
}
