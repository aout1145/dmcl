//! GTK4 前端的共享配置。
//!
//! 整个 GUI 只有一份 [`Config`]：GUI 入口用 [`init`] 把它放进进程级单例 [`ConfigStore`]，
//! 页面用 [`ConfigStore::config`] 拿只读句柄，写只能走 [`ConfigStore::update`]。
//!
//! 变更通知由共享配置自身的订阅完成：组件在 `init` 里订阅，收到消息后重读需要的字段；
//! 根组件也订阅一份，用来补建新 root 的主页并刷新标题栏菜单。
//!
//! [`ConfigStore::update`] 原地修改配置、通知订阅者，并在 tokio 上异步落盘；保存失败时
//! 回到 GLib 主线程调用调用方给的处理函数。落盘是 `update` 的一部分，调用方没有「忘记
//! 保存」或「忘记处理错误」的入口。
//!
//! 读 guard 要短命：`SharedState` 内部是 `RwLock`，不可重入，持着 guard 调 `update` 会
//! 自锁。用 `#[watch]` 读配置时一条语句内读完，不要让 guard 活到会写配置的回调里。

use std::future::Future;
use std::sync::{Arc, OnceLock};

use relm4::shared_state::SharedStateReadGuard;
use relm4::{Sender, SharedState};

use crate::config::Config;

/// 进程级单例。字段都是 `Send + Sync`，所以能放进 `static`。
static STORE: OnceLock<ConfigStore> = OnceLock::new();

/// 用启动时读到的配置初始化全局仓库，每个进程只调用一次。
pub(crate) fn init(config: Config) {
    config.download.apply_cache_settings();
    if STORE.set(ConfigStore::new(config)).is_err() {
        panic!("配置仓库被重复初始化");
    }
}

/// 全局配置仓库；组件需要用配置时直接取用，不再逐层传参。
pub(crate) fn store() -> &'static ConfigStore {
    STORE
        .get()
        .expect("配置仓库尚未初始化：GUI 入口要先调用 config_store::init")
}

/// 配置的只读句柄。克隆只是复制共享指针，读到的永远是当前那份配置。
#[derive(Clone)]
pub(crate) struct ConfigRef(Arc<SharedState<Config>>);

impl ConfigRef {
    /// 只读访问当前配置。
    pub fn read(&self) -> SharedStateReadGuard<'_, Config> {
        self.0.read()
    }

    /// 配置每次修改后向 `sender` 发送 `f(&Config)` 生成的消息；只保存发送端，不保存消息。
    pub fn subscribe<Msg>(
        &self,
        sender: &Sender<Msg>,
        f: impl Fn(&Config) -> Msg + Send + Sync + 'static,
    ) where
        Msg: Send + 'static,
    {
        self.0.subscribe(sender, f);
    }
}

pub(crate) struct ConfigStore {
    config: Arc<SharedState<Config>>,
    /// 串行化落盘；和配置锁分开，避免写文件时挡住读配置。
    save_lock: Arc<tokio::sync::Mutex<()>>,
}

impl ConfigStore {
    fn new(config: Config) -> Self {
        // SharedState 只能从 Default 构造；实例还没暴露出去，直接写入启动时读到的配置，
        // 不会触发任何订阅通知。
        let state = SharedState::new();
        *state.write_inner() = config;
        Self {
            config: Arc::new(state),
            save_lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    /// 配置的只读句柄。
    pub fn config(&self) -> ConfigRef {
        ConfigRef(Arc::clone(&self.config))
    }

    /// 原地修改配置、通知订阅者，并在 tokio 上异步落盘。
    ///
    /// 保存失败（或保存任务意外结束）时，回到 GLib 主线程调用 `on_error`。
    /// 必须在 GTK 主线程调用：`on_error` 直接用于弹框 / 发消息。
    pub fn update(
        &self,
        f: impl FnOnce(&mut Config),
        on_error: impl FnOnce(anyhow::Error) + 'static,
    ) {
        let saving = self.update_async(f);
        deliver_on_main(saving, move |result| {
            if let Err(err) = result {
                on_error(err);
            }
        });
    }

    /// 原地修改配置、通知订阅者，返回落盘 future。
    ///
    /// 修改与通知**同步**完成，调用方随后 `reload` 也能立刻读到新值；返回的 future 只负责
    /// 拿保存锁、克隆快照并写文件。后台任务可以直接 `.await` 它并自行决定怎么处理保存错误。
    pub fn update_async<T: FnOnce(&mut Config)>(
        &self,
        f: T,
    ) -> impl Future<Output = anyhow::Result<()>> + 'static + use<T> {
        self.apply(f);
        self.persist()
    }

    /// 把当前配置原样落盘，不修改值、不通知订阅者。
    ///
    /// 返回的 future 只负责拿保存锁、克隆快照并写文件，调用方可以放进组件命令里 await。
    pub fn save(&self) -> impl Future<Output = anyhow::Result<()>> + 'static + use<> {
        self.persist()
    }

    /// 拿保存锁、克隆当前快照并写盘。
    fn persist(&self) -> impl Future<Output = anyhow::Result<()>> + 'static + use<> {
        let config = Arc::clone(&self.config);
        let save_lock = Arc::clone(&self.save_lock);
        async move {
            let _saving = save_lock.lock().await;
            // 写盘不能跨 `await` 持读锁：先 clone 一份序列化用的快照。共享的那份配置
            // 没有变，这里只是给异步写文件用的临时副本。
            let snapshot = config.read().clone();
            snapshot.save().await
        }
    }

    /// 只改内存并通知订阅者，不落盘。
    fn apply(&self, f: impl FnOnce(&mut Config)) {
        let mut config = self.config.write();
        f(&mut config);
        // 写 guard 在这里释放，订阅者在释放时收到通知。
    }
}

/// 把后台落盘的 future 接到 GLib 主线程，并把结果交给非 `Send` 的回调。
///
/// `ConfigStore` 是进程级服务、回调来自各页面且捕获单线程状态，不能改成组件命令；
/// 这里保留唯一的最小桥接：tokio 任务只负责落盘，主线程 future 只负责回调。
fn deliver_on_main<F>(saving: F, on_done: impl FnOnce(anyhow::Result<()>) + 'static)
where
    F: Future<Output = anyhow::Result<()>> + Send + 'static,
{
    let handle = relm4::spawn(saving);
    relm4::spawn_local(async move {
        let result = match handle.await {
            Ok(result) => result,
            // 保存任务在回传结果之前结束：不能静默当成成功。
            Err(_) => Err(anyhow::anyhow!("保存配置任务意外结束")),
        };
        on_done(result);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    // 测试只走 apply / update_async：真正 await 保存会写 `Config::path()`，不能碰用户的配置。

    #[test]
    fn apply_changes_the_config_seen_through_existing_handles() {
        let store = ConfigStore::new(Config::default());
        let config = store.config();

        let before = config.read().launch.max_memory.unwrap_or(0);
        store.apply(|config| config.launch.max_memory = Some(before + 1));
        assert_eq!(config.read().launch.max_memory, Some(before + 1));
    }

    #[test]
    fn update_async_applies_before_the_save_future_is_polled() {
        let store = ConfigStore::new(Config::default());
        let config = store.config();
        let (sender, receiver) = relm4::channel();
        config.subscribe(&sender, |_| ());

        // 设置页依赖这个语义：改完立刻 reload，必须读到新值。
        let _saving = store.update_async(|config| config.launch.max_memory = Some(2048));
        assert_eq!(config.read().launch.max_memory, Some(2048));
        assert!(receiver.recv_sync().is_some());
        // 不 poll 保存 future，测试不会真的写配置文件；future 在这里随作用域丢弃。
    }

    #[test]
    fn apply_notifies_subscribers() {
        let store = ConfigStore::new(Config::default());
        let config = store.config();
        let (sender, receiver) = relm4::channel();
        config.subscribe(&sender, |_| ());

        store.apply(|_| ());
        assert!(receiver.recv_sync().is_some());
    }
}
