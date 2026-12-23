//! 游戏设置表单的纯状态：启动配置、继承覆盖、待写回字段与各组状态转换。
//!
//! 不依赖 GTK / relm4；组件只把事件交给这些方法，再根据返回值安排防抖写回。

use std::collections::BTreeSet;

use crate::config::{
    GameIntegrity, JavaChoice, JvmCompatibility, LaunchConfig, ProcessPriority, QuickPlayConfig,
    QuickPlayTarget,
};

use super::super::{
    GameOptionField, GameOptionGroup, GameOptionsState, GameOptionsUpdate, WINDOW_PRESETS,
    copy_fields, group_overridden,
};

/// 表单当前状态与尚未提交的改动。
pub(super) struct FormState {
    /// 当前生效的启动配置。
    pub(super) launch: LaunchConfig,
    /// 全局启动配置，用来显示继承项与恢复继承。
    pub(super) global: LaunchConfig,
    /// 实例页：每个选项都可以「使用全局配置」。
    pub(super) allow_inherit: bool,
    /// 目标里被覆盖的字段；全局配置没有覆盖层，为空。
    overrides: BTreeSet<GameOptionField>,
    /// 待写入目标的字段。
    dirty: BTreeSet<GameOptionField>,
    /// 待从目标删除、恢复继承的字段。
    inherit: BTreeSet<GameOptionField>,
}

impl FormState {
    pub(super) fn new(state: GameOptionsState, global: LaunchConfig, allow_inherit: bool) -> Self {
        Self {
            launch: state.launch,
            global,
            allow_inherit,
            overrides: state.overrides,
            dirty: BTreeSet::new(),
            inherit: BTreeSet::new(),
        }
    }

    /// 重新读取目标；会丢弃防抖队列里还没写回的改动。
    pub(super) fn reload(&mut self, state: GameOptionsState, global: LaunchConfig) {
        self.launch = state.launch;
        self.global = global;
        self.overrides = state.overrides;
        self.dirty.clear();
        self.inherit.clear();
    }

    /// 整组是否正在继承全局。
    pub(super) fn inherited(&self, group: GameOptionGroup) -> bool {
        self.allow_inherit && !group_overridden(&self.overrides, group)
    }

    pub(super) fn has_pending(&self) -> bool {
        !self.dirty.is_empty() || !self.inherit.is_empty()
    }

    fn mark_override(&mut self, fields: impl IntoIterator<Item = GameOptionField>) {
        for field in fields {
            self.overrides.insert(field);
            self.inherit.remove(&field);
            self.dirty.insert(field);
        }
    }

    /// 把一组字段恢复成全局值，并安排从目标删除；返回是否需要写回。
    pub(super) fn inherit_group(&mut self, group: GameOptionGroup) -> bool {
        let overridden = group_overridden(&self.overrides, group);
        copy_fields(&mut self.launch, &self.global, group.fields().iter());
        for field in group.fields() {
            self.dirty.remove(field);
            self.overrides.remove(field);
            if overridden {
                self.inherit.insert(*field);
            }
        }
        overridden
    }

    /// 取出本次要写回的字段；没有待写改动时返回 `None`。
    pub(super) fn take_update(&mut self) -> Option<GameOptionsUpdate> {
        if !self.has_pending() {
            return None;
        }
        Some(GameOptionsUpdate {
            launch: self.launch.clone(),
            fields: std::mem::take(&mut self.dirty),
            inherit: std::mem::take(&mut self.inherit),
        })
    }

    pub(super) fn set_account(&mut self, account: Option<String>) {
        self.launch.account = account;
        self.mark_override([GameOptionField::Account]);
    }

    pub(super) fn set_java(&mut self, choice: JavaChoice) {
        self.launch.java = choice;
        self.mark_override([GameOptionField::Java]);
    }

    /// 选中窗口化尺寸预设：写回宽高并切到窗口化。
    pub(super) fn set_window_preset(&mut self, index: u32) -> bool {
        let Some(preset) = WINDOW_PRESETS.get(index as usize) else {
            return false;
        };
        if !self.inherited(GameOptionGroup::Window)
            && !self.launch.fullscreen
            && preset.width == self.launch.window_width
            && preset.height == self.launch.window_height
        {
            return false;
        }
        self.launch.fullscreen = false;
        self.launch.window_width = preset.width;
        self.launch.window_height = preset.height;
        self.mark_override([
            GameOptionField::Fullscreen,
            GameOptionField::WindowWidth,
            GameOptionField::WindowHeight,
        ]);
        true
    }

    pub(super) fn set_window_fullscreen(&mut self, fullscreen: bool) -> bool {
        if !self.inherited(GameOptionGroup::Window) && self.launch.fullscreen == fullscreen {
            return false;
        }
        self.launch.fullscreen = fullscreen;
        self.mark_override([GameOptionField::Fullscreen]);
        true
    }

    /// 选中快速游玩目标；选「无」时清空配置。
    pub(super) fn select_quick_play(
        &mut self,
        target: Option<QuickPlayTarget>,
        value: String,
    ) -> bool {
        match target {
            None => {
                if self.launch.quick_play.is_none() && !self.inherited(GameOptionGroup::QuickPlay) {
                    return false;
                }
                self.launch.quick_play = None;
            }
            Some(target) => {
                if !self.inherited(GameOptionGroup::QuickPlay)
                    && self
                        .launch
                        .quick_play
                        .as_ref()
                        .is_some_and(|quick| quick.target == target)
                {
                    return false;
                }
                self.launch.quick_play = Some(QuickPlayConfig { target, value });
            }
        }
        self.mark_override([GameOptionField::QuickPlay]);
        true
    }

    /// 某个目标的输入框改了文本：自动选中该目标。
    pub(super) fn change_quick_play(&mut self, target: QuickPlayTarget, value: String) -> bool {
        if self
            .launch
            .quick_play
            .as_ref()
            .is_some_and(|quick| quick.target == target && quick.value == value)
        {
            return false;
        }
        self.launch.quick_play = Some(QuickPlayConfig { target, value });
        self.mark_override([GameOptionField::QuickPlay]);
        true
    }

    pub(super) fn select_game_integrity(&mut self, integrity: GameIntegrity) -> bool {
        if !self.inherited(GameOptionGroup::GameIntegrity)
            && self.launch.game_integrity == integrity
        {
            return false;
        }
        self.launch.game_integrity = integrity;
        self.mark_override([GameOptionField::GameIntegrity]);
        true
    }

    pub(super) fn change_game_args(&mut self, value: String) -> bool {
        if self.launch.additional_game == value {
            return false;
        }
        self.launch.additional_game = value;
        self.mark_override([GameOptionField::AdditionalGame]);
        true
    }

    pub(super) fn change_custom_info(&mut self, value: String) -> bool {
        if self.launch.custom_info == value {
            return false;
        }
        self.launch.custom_info = value;
        self.mark_override([GameOptionField::CustomInfo]);
        true
    }

    pub(super) fn select_process_priority(&mut self, priority: ProcessPriority) -> bool {
        if !self.inherited(GameOptionGroup::ProcessPriority)
            && self.launch.process_priority == priority
        {
            return false;
        }
        self.launch.process_priority = priority;
        self.mark_override([GameOptionField::ProcessPriority]);
        true
    }

    pub(super) fn select_gpu_preference(&mut self, enabled: bool) -> bool {
        if !self.inherited(GameOptionGroup::GpuPreference)
            && self.launch.prefer_discrete_gpu == enabled
        {
            return false;
        }
        self.launch.prefer_discrete_gpu = enabled;
        self.mark_override([GameOptionField::PreferDiscreteGpu]);
        true
    }

    /// 切换自动 / 手动分配内存；手动时用 `manual` 补齐两个值。
    pub(super) fn select_memory_mode(&mut self, auto: bool, manual: (u32, u32)) -> bool {
        if auto {
            if !self.inherited(GameOptionGroup::Memory)
                && self.launch.min_memory.is_none()
                && self.launch.max_memory.is_none()
            {
                return false;
            }
            self.launch.min_memory = None;
            self.launch.max_memory = None;
        } else {
            if !self.inherited(GameOptionGroup::Memory)
                && self.launch.min_memory.is_some()
                && self.launch.max_memory.is_some()
            {
                return false;
            }
            let (min, max) = manual;
            self.launch.min_memory = Some(min);
            self.launch.max_memory = Some(max);
        }
        self.mark_override([GameOptionField::MinMemory, GameOptionField::MaxMemory]);
        true
    }

    pub(super) fn change_memory(&mut self, min: u32, max: u32) -> bool {
        if self.launch.min_memory == Some(min) && self.launch.max_memory == Some(max) {
            return false;
        }
        self.launch.min_memory = Some(min);
        self.launch.max_memory = Some(max);
        self.mark_override([GameOptionField::MinMemory, GameOptionField::MaxMemory]);
        true
    }

    /// 切换 JVM 参数模式；`custom` 为 true 表示使用自定义参数。
    pub(super) fn select_jvm_args_mode(&mut self, custom: bool) -> bool {
        if custom {
            if !self.inherited(GameOptionGroup::JvmArgs) && self.launch.additional_jvm.is_some() {
                return false;
            }
            let value = self.launch.additional_jvm.clone().unwrap_or_default();
            self.launch.additional_jvm = Some(value);
        } else {
            if !self.inherited(GameOptionGroup::JvmArgs) && self.launch.additional_jvm.is_none() {
                return false;
            }
            self.launch.additional_jvm = None;
        }
        self.mark_override([GameOptionField::AdditionalJvm]);
        true
    }

    pub(super) fn change_jvm_args(&mut self, value: String) -> bool {
        if self.launch.additional_jvm.as_deref() == Some(value.as_str()) {
            return false;
        }
        self.launch.additional_jvm = Some(value);
        self.mark_override([GameOptionField::AdditionalJvm]);
        true
    }

    pub(super) fn select_jvm_compatibility(&mut self, compatibility: JvmCompatibility) -> bool {
        if !self.inherited(GameOptionGroup::JvmCompatibility)
            && self.launch.jvm_compatibility == compatibility
        {
            return false;
        }
        self.launch.jvm_compatibility = compatibility;
        self.mark_override([GameOptionField::JvmCompatibility]);
        true
    }

    pub(super) fn select_version_isolation(&mut self, enabled: bool) -> bool {
        if !self.inherited(GameOptionGroup::VersionIsolation)
            && self.launch.version_isolation == enabled
        {
            return false;
        }
        self.launch.version_isolation = enabled;
        self.mark_override([GameOptionField::VersionIsolation]);
        true
    }
}

/// 展开行收起时显示的小字：继承全局时明确写出来，否则显示当前值。
pub(super) fn group_subtitle(inherited: bool, value: String) -> String {
    if inherited {
        "使用全局配置".to_string()
    } else {
        value
    }
}

pub(super) fn option_selected(inherited: bool, matches: bool) -> bool {
    !inherited && matches
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(allow_inherit: bool, overrides: &[GameOptionField]) -> FormState {
        FormState::new(
            GameOptionsState {
                launch: LaunchConfig::default(),
                overrides: overrides.iter().copied().collect(),
            },
            LaunchConfig {
                max_memory: Some(2048),
                fullscreen: true,
                ..LaunchConfig::default()
            },
            allow_inherit,
        )
    }

    #[test]
    fn inherit_group_copies_global_and_queues_removal_only_when_overridden() {
        let mut state = form(true, &[GameOptionField::MaxMemory]);
        state.launch.max_memory = Some(1024);

        assert!(state.inherit_group(GameOptionGroup::Memory));
        assert_eq!(state.launch.max_memory, Some(2048));
        assert!(state.inherited(GameOptionGroup::Memory));

        let update = state.take_update().expect("有继承字段待写回");
        assert!(update.fields.is_empty());
        assert_eq!(
            update.inherit,
            [GameOptionField::MinMemory, GameOptionField::MaxMemory]
                .into_iter()
                .collect()
        );

        assert!(!state.inherit_group(GameOptionGroup::Memory));
        assert!(state.take_update().is_none());
    }

    #[test]
    fn choosing_an_option_while_inherited_overrides_even_the_same_value() {
        let mut state = form(true, &[]);
        assert!(state.inherited(GameOptionGroup::VersionIsolation));

        assert!(state.select_version_isolation(true));
        assert!(!state.inherited(GameOptionGroup::VersionIsolation));
        let update = state.take_update().unwrap();
        assert_eq!(
            update.fields,
            [GameOptionField::VersionIsolation].into_iter().collect()
        );

        assert!(!state.select_version_isolation(true));
    }

    #[test]
    fn changing_the_same_value_twice_does_not_requeue_after_flush() {
        let mut state = form(false, &[]);
        assert!(state.change_game_args("-foo".to_string()));
        assert!(state.take_update().is_some());
        assert!(!state.change_game_args("-foo".to_string()));
        assert!(state.take_update().is_none());
    }

    #[test]
    fn window_preset_and_fullscreen_toggle_share_the_window_group() {
        let mut state = form(false, &[]);
        state.launch.fullscreen = false;

        assert!(state.set_window_preset(1));
        assert_eq!(state.launch.window_width, 1280);
        assert_eq!(state.launch.window_height, 720);
        assert!(!state.set_window_preset(1));
        assert!(!state.set_window_preset(99));

        assert!(state.set_window_fullscreen(true));
        assert!(state.launch.fullscreen);
        assert!(!state.set_window_fullscreen(true));
    }

    #[test]
    fn quick_play_selection_and_typing_have_distinct_noop_rules() {
        let mut state = form(false, &[]);
        assert!(state.select_quick_play(Some(QuickPlayTarget::Singleplayer), "world".to_string()));
        // 再次点击已经选中的目标行不改变值；但新文本会写入。
        assert!(
            !state.select_quick_play(Some(QuickPlayTarget::Singleplayer), "ignored".to_string())
        );
        assert!(state.change_quick_play(QuickPlayTarget::Singleplayer, "other".to_string()));
        assert!(!state.change_quick_play(QuickPlayTarget::Singleplayer, "other".to_string()));
        let quick = state.launch.quick_play.clone().unwrap();
        assert_eq!(quick.value, "other");
        assert!(state.select_quick_play(None, String::new()));
        assert!(state.launch.quick_play.is_none());
    }

    #[test]
    fn memory_mode_switches_between_auto_and_manual_values() {
        let mut state = form(false, &[]);
        assert!(state.select_memory_mode(false, (512, 1024)));
        assert_eq!(state.launch.min_memory, Some(512));
        assert_eq!(state.launch.max_memory, Some(1024));
        assert!(!state.select_memory_mode(false, (512, 1024)));

        assert!(state.change_memory(256, 2048));
        assert_eq!(state.launch.max_memory, Some(2048));

        assert!(state.select_memory_mode(true, (1, 2)));
        assert!(state.launch.min_memory.is_none());
        assert!(state.launch.max_memory.is_none());
        assert!(!state.select_memory_mode(true, (1, 2)));
    }

    #[test]
    fn jvm_args_distinguish_default_from_empty_custom() {
        let mut state = form(false, &[]);
        assert!(state.select_jvm_args_mode(true));
        assert_eq!(state.launch.additional_jvm.as_deref(), Some(""));
        assert!(!state.select_jvm_args_mode(true));
        assert!(state.change_jvm_args("-Xmx1G".to_string()));
        assert!(state.select_jvm_args_mode(false));
        assert!(state.launch.additional_jvm.is_none());
        assert!(!state.select_jvm_args_mode(false));
    }

    #[test]
    fn reload_discards_pending_edits_and_takes_target_state() {
        let mut state = form(false, &[]);
        state.change_custom_info("custom".to_string());
        assert!(state.has_pending());

        state.reload(
            GameOptionsState {
                launch: LaunchConfig {
                    custom_info: "from-target".to_string(),
                    ..LaunchConfig::default()
                },
                overrides: BTreeSet::new(),
            },
            LaunchConfig::default(),
        );
        assert!(!state.has_pending());
        assert_eq!(state.launch.custom_info, "from-target");
        assert!(state.take_update().is_none());
    }
}
