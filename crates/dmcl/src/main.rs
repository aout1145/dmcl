//! `dacite` 二进制的入口。
//!
//! 步骤：解析参数 → 取得单实例锁 → 同步读一次配置 → 无子命令走默认路径（GUI 或帮助），其余命令分发。
//!
//! GUI 必须占主线程跑 GLib 主循环，所以这里**不用** `#[tokio::main]`：先同步地把命令
//! 定下来，走 GUI 就直接启动，其余命令再建 tokio runtime 执行。

// 带 `gtk4` 的构建是窗口程序，双击不会多出一个控制台窗口；代价是同一份 exe 从终端
// 运行也看不到输出，要命令行请用不带 `gtk4` 的构建。
#![cfg_attr(all(windows, feature = "gtk4"), windows_subsystem = "windows")]

use dmcl::lock::{AcquireOutcome, Role};
use dmcl_cli::{Cli, Commands};
use dmcl_config::{Config, LoadedConfig};
use dmcl_task::Cancelled;

fn main() {
    if let Err(err) = real_main() {
        if is_cancelled(&err) {
            eprintln!("已取消。");
            std::process::exit(130);
        }
        eprintln!("错误：{err:#}");
        std::process::exit(1);
    }
}

/// 错误链里是否有任务取消。
fn is_cancelled(err: &anyhow::Error) -> bool {
    err.chain()
        .any(|cause| cause.downcast_ref::<Cancelled>().is_some())
}

fn real_main() -> anyhow::Result<()> {
    let parsed = Cli::parse_localized();
    if let Some(Commands::Gui { frontend, .. }) = &parsed.command {
        dmcl::gui::validate(frontend.as_deref())?;
    }
    // 单实例锁必须在读写配置之前取得，避免与已运行实例并发改写配置。
    let wants_gui = match &parsed.command {
        None => dmcl::gui::is_available(None),
        Some(Commands::Gui { .. }) => true,
        _ => false,
    };
    let role = if wants_gui { Role::Gui } else { Role::Cli };
    match dmcl::lock::acquire(role)? {
        AcquireOutcome::Acquired => {}
        AcquireOutcome::WokenExistingGui => return Ok(()),
        AcquireOutcome::AlreadyRunning => {
            if role == Role::Gui {
                dmcl::gui::show_already_running_error();
            }
            return Err(anyhow::anyhow!("Dacite 已在运行"));
        }
    }
    // 启动时同步读一次配置：GUI 必须在建窗口 / GLib 主循环之前拿到它。
    let LoadedConfig { config, error } = Config::load_sync(None);
    config.download.apply_cache_settings();
    // 命令行先打印全局配置恢复结果，避免后面的参数错误让提示消失。
    let is_cli = matches!(
        &parsed.command,
        Some(command) if !matches!(command, Commands::Gui { .. })
    );
    if is_cli && let Some(error) = &error {
        dmcl_cli::print_config_warnings(error);
    }
    let root_name = match parsed.root.as_deref() {
        Some(name) => match config.minecraft.root_path(name) {
            Ok(_) => name.to_string(),
            Err(err) => {
                if !is_cli && let Some(error) = &error {
                    dmcl_cli::print_config_warnings(error);
                }
                return Err(anyhow::anyhow!("参数 --root={name} 无效：{err:#}"));
            }
        },
        None => config.minecraft.default_root_name()?.to_string(),
    };
    let loaded = LoadedConfig { config, error };

    match parsed.command {
        // 无子命令：有 GUI 前端就启动 GUI，没有就打印帮助并退出。
        None => dmcl::gui::run_default(loaded, root_name),
        // 显式 `gui`：前端不可用时直接报错，不回退。
        Some(Commands::Gui { frontend, renderer }) => {
            let gui_available = dmcl::gui::is_available(frontend.as_deref());
            if !gui_available && let Some(error) = &loaded.error {
                dmcl_cli::print_config_warnings(error);
            }
            dmcl::gui::run(frontend, loaded, root_name, renderer)
        }
        Some(command) => {
            let mut config = loaded.config;
            let root_path = config.minecraft.root_path(&root_name)?;
            let runtime = tokio::runtime::Runtime::new()?;
            runtime.block_on(dmcl_cli::dispatch(command, &mut config, &root_path))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_is_recognized_through_context() {
        let err = anyhow::Error::new(Cancelled).context("任务「下载」失败");
        assert!(is_cancelled(&err));
        assert!(!is_cancelled(&anyhow::anyhow!("其他错误")));
    }
}
