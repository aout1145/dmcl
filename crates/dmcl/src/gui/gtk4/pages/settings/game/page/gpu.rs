//! 显卡偏好分组：启动游戏时是否优先使用独立显卡。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::prelude::*;

use crate::gui::gtk4::pages::settings::common::FixedRow;

use super::super::{GameOptionField, GameOptionGroup};
use super::{notify, GameOptionsMsg, GameOptionsPage, GroupView};

pub(super) struct GpuPreferenceGroup {
    pub(super) expander: adw::ExpanderRow,
    inherit: FixedRow,
    on: FixedRow,
    off: FixedRow,
}

impl GpuPreferenceGroup {
    pub(super) fn new(allow_inherit: bool, sender: &ComponentSender<GameOptionsPage>) -> Self {
        let expander = adw::ExpanderRow::builder()
            .title("显卡偏好")
            .use_markup(false)
            .show_enable_switch(false)
            .build();
        expander.set_visible(cfg!(any(target_os = "linux", target_os = "windows")));

        let inherit = FixedRow::builder("使用全局配置").build();
        inherit.row().connect_activated({
            let sender = sender.clone();
            move |_| {
                notify(
                    &sender,
                    GameOptionsMsg::Inherit(GameOptionGroup::GpuPreference),
                )
            }
        });
        if allow_inherit {
            expander.add_row(inherit.row());
        }
        let on = FixedRow::builder("优先独立显卡").build();
        on.set_subtitle("启动游戏时请求使用独立显卡");
        on.row().connect_activated({
            let sender = sender.clone();
            move |_| notify(&sender, GameOptionsMsg::GpuPreferenceSelected(1))
        });
        let off = FixedRow::builder("不指定").build();
        off.set_subtitle("使用系统默认显卡");
        off.row().connect_activated({
            let sender = sender.clone();
            move |_| notify(&sender, GameOptionsMsg::GpuPreferenceSelected(2))
        });
        expander.add_row(on.row());
        expander.add_row(off.row());

        Self {
            expander,
            inherit,
            on,
            off,
        }
    }
}

/// 同步对勾、继承状态与小字。
pub(super) fn sync(group: &GpuPreferenceGroup, view: GroupView<'_>) {
    group.inherit.set_selected(view.inherited);
    group
        .on
        .set_selected(!view.inherited && view.launch.prefer_discrete_gpu);
    group
        .off
        .set_selected(!view.inherited && !view.launch.prefer_discrete_gpu);
    group
        .expander
        .set_subtitle(&view.subtitle(preference_label(view.launch.prefer_discrete_gpu)));
    if view.allow_inherit {
        group
            .inherit
            .set_subtitle(&preference_label(view.global.prefer_discrete_gpu));
    }
}

/// 选中开启 / 关闭；0 表示恢复继承。
pub(super) fn selected(
    page: &mut GameOptionsPage,
    index: u32,
    sender: &ComponentSender<GameOptionsPage>,
) {
    match index {
        0 => page.inherit_group(GameOptionGroup::GpuPreference, sender),
        1 | 2 => {
            let value = index == 1;
            if value == page.launch.prefer_discrete_gpu
                && !page.inherited(GameOptionGroup::GpuPreference)
            {
                return;
            }
            page.launch.prefer_discrete_gpu = value;
            page.mark_override([GameOptionField::PreferDiscreteGpu]);
            page.sync_ui();
            page.schedule_flush(sender);
        }
        _ => {}
    }
}

fn preference_label(enabled: bool) -> String {
    if enabled {
        "开启".to_string()
    } else {
        "关闭".to_string()
    }
}
