//! 应用入口：GTK 初始化、主题 / CSS 挂载与菜单 action 注册。

use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::{AppModel, AppMsg, config_store, config_warning, header, renderer, tasks, toast};
use crate::ActivateRegistrar;
use crate::pages::browse::content::CSS as CONTENT_DOWNLOAD_CSS;
use crate::pages::download::common;
use crate::pages::settings::{APPEARANCE_CSS, apply_accent, apply_font_scale, apply_theme};
use crate::widgets::content_change::CSS as CONTENT_CHANGE_CSS;
use crate::widgets::content_list::CSS as CONTENT_LIST_CSS;
use crate::widgets::icon_picker::CSS as ICON_PICKER_CSS;
use dmcl_config::{Config, Gtk4Renderer, LoadedConfig};

/// 注册主菜单项对应的应用级 action 与快捷键。
pub(super) fn register_menu_actions(sender: &ComponentSender<AppModel>) {
    let app = relm4::main_adw_application();

    let action = gtk::gio::SimpleAction::new("preferences", None);
    let input = sender.input_sender().clone();
    action.connect_activate(move |_, _| {
        let _ = input.send(AppMsg::OpenPreferences);
    });
    app.add_action(&action);
    app.set_accels_for_action("app.preferences", &["<Control>comma"]);

    let action = gtk::gio::SimpleAction::new("about", None);
    let input = sender.input_sender().clone();
    action.connect_activate(move |_, _| {
        let _ = input.send(AppMsg::About);
    });
    app.add_action(&action);
}

/// 启动 GTK4 界面；窗口关闭前一直阻塞在主线程。
pub(crate) fn run(
    loaded: LoadedConfig,
    startup_root: String,
    renderer: Option<Gtk4Renderer>,
    register_activate: ActivateRegistrar,
) -> anyhow::Result<()> {
    // 只有配置文件确实不存在才算首次启动；权限等其它错误交给配置警告处理。
    let first_run = std::fs::metadata(Config::path())
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound);
    // 配置只读一次，之后所有页面都从全局仓库取；加载警告留给根组件弹窗。
    let LoadedConfig { config, error } = loaded;
    // 渲染器要在 GTK 初始化前选定，`RelmApp::new` 里就会调用 `gtk::init()`。
    // 命令行只覆盖本次运行，不写回配置。
    renderer::apply(renderer.unwrap_or(config.gtk4.renderer));
    config_store::init(config);
    // 只把程序名传给 GApplication：`dacite gui` 里的 `gui` 是给我们自己解析的，
    // 别让它被当成要打开的文件（否则 GLib 会警告 "can not open files"）。
    let mut args: Vec<String> = std::env::args().take(1).collect();
    if args.is_empty() {
        args.push("dacite".to_string());
    }
    let app = RelmApp::new("io.github.aout1145.DMCL").with_args(args);
    // 在构建窗口之前落到 libadwaita，避免先用系统样式画一帧再切换。
    let (theme, accent, font_scale) = {
        let config = config_store::store().config();
        let config = config.read();
        (
            config.gtk4.theme,
            config.gtk4.accent,
            config.gtk4.font_scale,
        )
    };
    apply_theme(theme);
    apply_accent(accent);
    apply_font_scale(font_scale);
    // 各模块自带自己的全局 CSS，这里统一挂上。
    for css in [
        header::CSS,
        APPEARANCE_CSS,
        CONTENT_LIST_CSS,
        CONTENT_CHANGE_CSS,
        ICON_PICKER_CSS,
        crate::pages::home::CSS,
        crate::pages::settings::CSS,
        common::CSS,
        CONTENT_DOWNLOAD_CSS,
        tasks::CSS,
        toast::CSS,
        config_warning::CSS,
    ] {
        relm4::set_global_css_with_priority(css, relm4::gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
    }
    app.run::<AppModel>((error, startup_root, first_run, register_activate));
    Ok(())
}
