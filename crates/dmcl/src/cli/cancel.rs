//! 把 Ctrl-C 接到任务图上。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use dmcl_task::CancelHandle;

/// 第一次 Ctrl-C 请求取消，之后直接退出进程。
///
/// 取消后任务图会执行已登记的回滚（例如删除没装完的版本目录）；不想等回滚时再按一次
/// Ctrl-C 就能立刻结束。`cancelled` 与进度打印机共享，用来压掉取消引发的成批失败输出。
pub(crate) fn cancel_on_ctrl_c(cancel: CancelHandle, cancelled: Arc<AtomicBool>) {
    tokio::spawn(async move {
        let mut cancelling = false;
        while tokio::signal::ctrl_c().await.is_ok() {
            if cancelling {
                eprintln!("再次收到 Ctrl-C，直接退出。");
                std::process::exit(130);
            }
            cancelling = true;
            eprintln!("正在取消，再按一次 Ctrl-C 直接退出。");
            cancelled.store(true, Ordering::SeqCst);
            cancel.cancel();
        }
    });
}
