//! 「关于」对话框。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

const REPOSITORY_URL: &str = "https://github.com/aout1145/dmcl";
const ISSUES_URL: &str = "https://github.com/aout1145/dmcl/issues";

const THIRD_PARTY_ASSETS: &str = "\
方块与加载器图标取自 Minecraft Wiki、NeoForged 与 OptiFine 官网，版权归各自作者与 Mojang / \
Microsoft 所有。\n\n\
Dacite 图标与标志中的材质取自 TerraFirmaCraft TNG（EUPL-1.2），「Dacite」字样使用 Minecraft \
原版字形，版权分别归 TFC 作者与 Mojang / Microsoft 所有。\n\n\
以上素材不适用本项目的 GPL 许可。";

const THIRD_PARTY_SOFTWARE: &str = "\
Dacite 使用 GTK 4 / libadwaita（LGPL-2.1-or-later）、relm4（MIT）、Tokio（MIT）、reqwest\
（MIT / Apache-2.0）、serde / serde_json（MIT / Apache-2.0）、clap（MIT / Apache-2.0）等开源库，\
版权归各项目作者所有。\n\n\
旧版本的中文输入补丁会生成改写过的 LWJGL 2.9.x 类；LWJGL 以 BSD-3-Clause 发布，版权归 LWJGL \
项目作者所有。\n\n\
完整依赖列表见仓库中的 Cargo.lock，各库许可证见对应项目仓库。";

/// 在主窗口上打开「关于」。
pub(crate) fn show(parent: &impl IsA<gtk::Widget>) {
    let about = adw::AboutDialog::new();
    about.set_application_name("Dacite");
    about.set_application_icon("io.github.aout1145.DMCL");
    about.set_version(env!("DMCL_DISPLAY_VERSION"));
    about.set_developer_name("a_out_");
    about.set_developers(&["a_out_ https://github.com/aout1145"]);
    about.set_comments("非官方 Minecraft 启动器");
    about.set_copyright("© 2026 a_out_");
    about.set_license_type(gtk::License::Gpl30);
    about.set_website(REPOSITORY_URL);
    about.add_link("报告问题", ISSUES_URL);

    about.add_legal_section(
        "第三方素材",
        None,
        gtk::License::Custom,
        Some(THIRD_PARTY_ASSETS),
    );
    about.add_legal_section(
        "第三方软件",
        None,
        gtk::License::Custom,
        Some(THIRD_PARTY_SOFTWARE),
    );

    about.add_credit_section(Some("测试"), &["ShaXingAn https://github.com/ShaXingAn"]);

    // 默认 360sp 会把主页面的入口卡片拉得很瘦长，这里固定宽度 480。
    // AdwAboutDialog 首次布局前的自然高度偏小，present 后在空闲回调里重新设置宽度，
    // 让它按完整内容重算高度；子页面沿用这个高度，内容超出时在页内滚动。
    about.set_content_width(480);
    about.present(Some(parent));
    gtk::glib::idle_add_local_once(move || {
        about.set_content_width(480);
    });
}
