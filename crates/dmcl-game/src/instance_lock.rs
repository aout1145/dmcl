//! 实例级互斥：按 `(root, 版本名)` 串行化同一实例上的安装、更新与启动。
//!
//! 锁只在当前进程内生效。调用方把获取 / 持有锁作为任务图的第一步，后续任务通过依赖
//! 等待它，或把它作为已取得的锁交给任务图保存；锁随任务图结束释放。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex, Weak};

use dmcl_task::{Task, task_fn};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::version::VersionRef;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct InstanceKey {
    root: PathBuf,
    name: String,
}

static LOCKS: LazyLock<Mutex<HashMap<InstanceKey, Weak<AsyncMutex<()>>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// 已取得的实例锁；克隆只是共享同一把锁，所有克隆释放后才会解锁。
#[derive(Clone)]
pub struct InstanceLock {
    _guard: Arc<OwnedMutexGuard<()>>,
}

impl InstanceLock {
    /// 等待并取得 `reference` 对应实例的锁。
    pub async fn acquire(reference: &VersionRef) -> Self {
        let key = InstanceKey {
            root: dmcl_mcmeta::layout::absolute(&reference.root),
            name: reference.name.clone(),
        };
        let mutex = {
            let mut locks = LOCKS.lock().unwrap_or_else(|error| error.into_inner());
            locks.retain(|_, weak| weak.strong_count() > 0);
            match locks.get(&key).and_then(Weak::upgrade) {
                Some(mutex) => mutex,
                None => {
                    let mutex = Arc::new(AsyncMutex::new(()));
                    locks.insert(key, Arc::downgrade(&mutex));
                    mutex
                }
            }
        };
        Self {
            _guard: Arc::new(mutex.lock_owned().await),
        }
    }
}

/// 任务图第一步：取得实例锁，返回的锁保存在该节点输出里直到整张图结束。
pub fn lock_instance_task(reference: VersionRef) -> impl Task<(), InstanceLock> + 'static {
    task_fn(move |_: (), _ctx| {
        let reference = reference.clone();
        async move { Ok(InstanceLock::acquire(&reference).await) }
    })
}

/// 任务图第一步：把调用方已经取得的锁放进节点输出，供后续任务作为依赖持有。
pub fn hold_instance_lock_task(lock: InstanceLock) -> impl Task<(), InstanceLock> + 'static {
    task_fn(move |_: (), _ctx| {
        let lock = lock.clone();
        async move { Ok(lock) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn reference(name: &str) -> VersionRef {
        let root = std::env::temp_dir().join(format!("dmcl-instance-lock-{}", std::process::id()));
        VersionRef::new(root, name)
    }

    #[tokio::test]
    async fn same_instance_waits_for_the_lock() {
        let reference = reference("inst");
        let first = InstanceLock::acquire(&reference).await;
        let mut waiting = tokio::spawn({
            let reference = reference.clone();
            async move { InstanceLock::acquire(&reference).await }
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut waiting)
                .await
                .is_err()
        );
        drop(first);
        let _second = tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap();
    }

    #[tokio::test]
    async fn different_instances_do_not_block_each_other() {
        let first = InstanceLock::acquire(&reference("one")).await;
        let second = tokio::time::timeout(
            Duration::from_secs(1),
            InstanceLock::acquire(&reference("two")),
        )
        .await
        .unwrap();
        drop((first, second));
    }
}
