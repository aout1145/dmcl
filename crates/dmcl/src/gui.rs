//! 图形前端分派。
//!
//! 目前只有 GTK4（libadwaita）一个前端，实现在 `dmcl-gtk4` crate 里，由 cargo feature
//! `gtk4` 门控（默认关，用 `--features gtk4` 开启）。显式的 `gui` 命令在前端不可用时
//! 直接报错；无子命令走 [`run_default`]（有前端就启动 GUI，否则打印帮助并退出）。

use anyhow::{Result, anyhow};

use dmcl_config::{Gtk4Renderer, LoadedConfig};

/// 不指定前端（`dacite gui`）时用哪个。
pub fn default_frontend() -> &'static str {
    "gtk4"
}

/// 指定的前端是否编译进了这份构建。
pub fn is_available(frontend: Option<&str>) -> bool {
    let frontend = frontend.unwrap_or(default_frontend());
    match frontend {
        #[cfg(feature = "gtk4")]
        "gtk4" => true,
        _ => false,
    }
}

/// GUI 启动被单实例锁拒绝时弹窗提示；没有 GUI 前端时什么也不做。
pub fn show_already_running_error() {
    let heading = "无法启动 Dacite";
    let body = "已有 Dacite 进程在运行（可能是命令行命令），请等待其结束后再启动图形界面。";
    #[cfg(feature = "gtk4")]
    dmcl_gtk4::show_error(heading, body);
    #[cfg(not(feature = "gtk4"))]
    let _ = (heading, body);
}

/// 校验请求的前端是否可用；不可用时返回与 [`run`] 相同的错误。
pub fn validate(frontend: Option<&str>) -> Result<()> {
    let frontend = frontend.unwrap_or_else(|| default_frontend());
    if is_available(Some(frontend)) {
        Ok(())
    } else {
        Err(unsupported_frontend(frontend))
    }
}

fn unsupported_frontend(frontend: &str) -> anyhow::Error {
    let hint = if cfg!(feature = "gtk4") {
        ""
    } else {
        "；这份构建没有包含 gtk4 前端（用 `--features gtk4` 重新构建）"
    };
    anyhow!("没有可用的 gui 前端：{frontend}{hint}")
}

/// 无子命令时的默认路径：有 GUI 前端就启动 GUI，否则打印帮助并以非零状态退出。
pub fn run_default(loaded: LoadedConfig, root_name: String) -> Result<()> {
    if is_available(None) {
        run(None, loaded, root_name, None)
    } else {
        if let Some(error) = &loaded.error {
            dmcl_cli::print_config_warnings(error);
        }
        dmcl_cli::print_help()?;
        std::process::exit(1)
    }
}

/// 启动图形前端，直到窗口关闭才返回。
///
/// 前端不可用时**直接报错**；回退只发生在无子命令的默认路径 [`run_default`] 上。
/// `renderer` 来自 `--renderer`，只覆盖本次运行，不写回配置。
pub fn run(
    frontend: Option<String>,
    loaded: LoadedConfig,
    root_name: String,
    renderer: Option<Gtk4Renderer>,
) -> Result<()> {
    // 没编译 gtk4 时 loaded / root_name / renderer 不会进入 gtk4::run，
    // 显式消费掉避免 unused 警告。
    #[cfg(not(feature = "gtk4"))]
    let _ = (loaded, root_name, renderer);
    let frontend = frontend.unwrap_or_else(|| default_frontend().to_string());
    match frontend.as_str() {
        #[cfg(feature = "gtk4")]
        "gtk4" => dmcl_gtk4::run(loaded, root_name, renderer, |handler| {
            crate::lock::set_activate_handler(handler);
        }),
        other => Err(unsupported_frontend(other)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_config::{Config, LoadedConfig};

    #[test]
    fn availability_matches_the_compiled_feature() {
        assert_eq!(is_available(None), cfg!(feature = "gtk4"));
        assert_eq!(is_available(Some("gtk4")), cfg!(feature = "gtk4"));
        assert!(!is_available(Some("other")));
    }

    #[test]
    fn unknown_frontend_is_an_error() {
        let config = Config::default();
        let loaded = LoadedConfig {
            config: config.clone(),
            error: None,
        };
        let root_name = config.minecraft.default_root_name().unwrap().to_string();
        let err = validate(Some("other")).unwrap_err();
        assert!(err.to_string().contains("没有可用的 gui 前端"));
        let err = run(Some("other".to_string()), loaded, root_name, None).unwrap_err();
        assert!(err.to_string().contains("没有可用的 gui 前端"));
    }
}
