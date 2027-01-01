//! 新建实例页的消息。

use dmcl_install::LoaderKind;

use crate::pages::download::common::version_select::VersionItem;
use crate::widgets::instance_icon::IconChoice;

/// 页面消息。
#[derive(Debug)]
pub(crate) enum CustomMsg {
    /// Minecraft 版本下拉的选择变化。
    McChanged(Option<VersionItem>),
    /// 某个加载器下拉的选择变化。
    LoaderChanged {
        kind: LoaderKind,
        item: Option<VersionItem>,
    },
    /// 实例名称显示值变化（自动命名 / 用户编辑都会发）。
    NameChanged(String),
    /// 用户点了安装按钮。
    Install {
        name: String,
        category: String,
        icon: IconChoice,
    },
}
