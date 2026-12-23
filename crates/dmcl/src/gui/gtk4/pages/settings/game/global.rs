//! 把游戏设置表单绑定到全局共享配置。
//!
//! 表单只发字段级改动，这里负责把改动写进 `Config::launch` 并异步落盘；保存失败用首选项
//! 页的 toast 提示。

use std::collections::BTreeSet;
use std::rc::Rc;

use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell, config_store};

use super::{GameOptionsState, GameOptionsTarget, GameOptionsUpdate, SaveTask, apply_update};

/// 「全局游戏选项」分类的落点。
pub(crate) struct GlobalGameOptionsTarget {
    config: ConfigRef,
    shell: Rc<Shell>,
    page_toast: PageToast,
}

impl GlobalGameOptionsTarget {
    pub(crate) fn new(shell: Rc<Shell>, page_toast: PageToast, config: ConfigRef) -> Self {
        Self {
            config,
            shell,
            page_toast,
        }
    }
}

impl GameOptionsTarget for GlobalGameOptionsTarget {
    fn load(&self) -> GameOptionsState {
        GameOptionsState {
            launch: self.config.read().launch.clone(),
            overrides: BTreeSet::new(),
        }
    }

    fn save(&self, update: GameOptionsUpdate) -> Option<SaveTask> {
        let shell = Rc::clone(&self.shell);
        let page_toast = self.page_toast.clone();
        config_store::store().update(
            move |config| apply_update(&mut config.launch, &update),
            move |err| shell.page_toast(&page_toast, &format!("保存配置失败：{err:#}")),
        );
        None
    }

    fn finish_save(&self, _result: Result<(), String>) {}
}
