//! 把游戏设置表单绑定到某个实例的 `dmcl.json` 覆盖层。
//!
//! 表单只提交字段级改动：`fields` 写进实例文件，`inherit` 从实例文件删掉。实例文件不适合
//! 走全局配置仓库，所以页面把这里返回的 [`SaveTask`] 交给后台命令执行，写盘期间用一份
//! 乐观状态遮住「已经提交但还没写完」的窗口期。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use dmcl_game::{InstanceLock, VersionRef};
use serde_json::{Map, Value};

use super::{GameOptionField, GameOptionsState, GameOptionsTarget, GameOptionsUpdate, copy_fields};
use crate::config::{instance_config_path, write_instance_launch};
use crate::gui::gtk4::app::{ConfigRef, PageToast, Shell};

/// 等待后台写线程独占的实例状态。
struct InstanceState {
    name: String,
    /// 写入还没落盘时的乐观状态；`pending > 0` 时优先返回它。
    optimistic: Option<GameOptionsState>,
    /// 还没结束的写入数量。
    pending: u32,
}

/// 一次实例覆盖层写盘任务；由页面作为后台命令执行，避免在目标里直接 spawn。
pub(crate) struct SaveTask {
    root: PathBuf,
    name: String,
    set: Map<String, Value>,
    remove: Vec<String>,
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl SaveTask {
    pub(crate) async fn run(self) -> Result<(), String> {
        let _writing = self.write_lock.lock().await;
        let lock =
            InstanceLock::acquire(&VersionRef::new(self.root.clone(), self.name.clone())).await;
        let remove: Vec<&str> = self.remove.iter().map(String::as_str).collect();
        write_instance_launch(&self.root, &self.name, self.set, &remove, &lock)
            .await
            .map_err(|err| format!("{err:#}"))
    }
}

/// 实例启动设置的落点。
pub(crate) struct InstanceGameOptionsTarget {
    config: ConfigRef,
    shell: Rc<Shell>,
    page_toast: PageToast,
    root: PathBuf,
    state: Mutex<InstanceState>,
    /// 串行化对同一个实例文件的写入。
    write_lock: Arc<tokio::sync::Mutex<()>>,
}

impl InstanceGameOptionsTarget {
    pub(crate) fn new(
        config: ConfigRef,
        shell: Rc<Shell>,
        page_toast: PageToast,
        root: PathBuf,
        name: String,
    ) -> Self {
        Self {
            config,
            shell,
            page_toast,
            root,
            state: Mutex::new(InstanceState {
                name,
                optimistic: None,
                pending: 0,
            }),
            write_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// 实例改名后把后续读写指向新目录。
    pub(crate) fn rename(&self, name: &str) {
        self.state.lock().expect("实例目标状态锁已中毒").name = name.to_string();
    }

    fn read_state(&self, name: &str) -> GameOptionsState {
        let launch = self
            .config
            .read()
            .load_instance_sync(&self.root, name)
            .launch;
        GameOptionsState {
            launch,
            overrides: read_overrides(&self.root, name),
        }
    }

    /// 把这次改动叠加到当前状态上，得到写盘期间展示给表单的值。
    fn optimistic_state(
        &self,
        base: GameOptionsState,
        update: &GameOptionsUpdate,
    ) -> GameOptionsState {
        let mut state = base;
        copy_fields(&mut state.launch, &update.launch, &update.fields);
        let global = self.config.read().launch.clone();
        copy_fields(&mut state.launch, &global, &update.inherit);
        for field in &update.fields {
            state.overrides.insert(*field);
        }
        for field in &update.inherit {
            state.overrides.remove(field);
        }
        state
    }

    fn submit(&self, update: GameOptionsUpdate) -> SaveTask {
        let mut set = Map::new();
        let serialized = serde_json::to_value(&update.launch).expect("LaunchConfig 总能序列化");
        for field in &update.fields {
            if let Some(value) = serialized.get(field.key()) {
                set.insert(field.key().to_string(), value.clone());
            }
        }
        let remove: Vec<String> = update
            .inherit
            .iter()
            .map(|field| field.key().to_string())
            .collect();

        let name = {
            let mut state = self.state.lock().expect("实例目标状态锁已中毒");
            let name = state.name.clone();
            let base = if state.pending > 0 {
                state
                    .optimistic
                    .clone()
                    .unwrap_or_else(|| self.read_state(&name))
            } else {
                self.read_state(&name)
            };
            state.optimistic = Some(self.optimistic_state(base, &update));
            state.pending += 1;
            name
        };

        SaveTask {
            root: self.root.clone(),
            name,
            set,
            remove,
            write_lock: Arc::clone(&self.write_lock),
        }
    }
}

impl GameOptionsTarget for InstanceGameOptionsTarget {
    fn load(&self) -> GameOptionsState {
        let mut state = self.state.lock().expect("实例目标状态锁已中毒");
        let name = state.name.clone();
        if state.pending > 0
            && let Some(optimistic) = state.optimistic.clone()
        {
            return optimistic;
        }
        let loaded = self.read_state(&name);
        state.optimistic = Some(loaded.clone());
        loaded
    }

    fn save(&self, update: GameOptionsUpdate) -> Option<SaveTask> {
        Some(self.submit(update))
    }

    fn finish_save(&self, result: Result<(), String>) {
        let mut state = self.state.lock().expect("实例目标状态锁已中毒");
        state.pending = state.pending.saturating_sub(1);
        match result {
            Ok(()) if state.pending > 0 => {}
            Ok(()) => state.optimistic = None,
            Err(detail) => {
                // 失败只结束这次写入；可能还有后续写入在途，pending 计数保持准确。
                state.optimistic = None;
                drop(state);
                self.shell
                    .page_toast(&self.page_toast, &format!("保存实例配置失败：{detail}"));
            }
        }
    }
}

/// 读实例文件里 `launch` 段出现过的字段；坏掉的字段也算覆盖，用户可以用「使用全局配置」删掉。
fn read_overrides(root: &Path, name: &str) -> BTreeSet<GameOptionField> {
    let path = instance_config_path(root, name);
    let Ok(text) = std::fs::read_to_string(path) else {
        return BTreeSet::new();
    };
    let Ok(value) = serde_json::from_str::<Value>(&text) else {
        return BTreeSet::new();
    };
    value
        .get("launch")
        .and_then(Value::as_object)
        .map(|launch| {
            launch
                .keys()
                .filter_map(|key| GameOptionField::from_key(key))
                .collect()
        })
        .unwrap_or_default()
}
