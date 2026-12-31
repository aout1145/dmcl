//! 游戏设置页与各分组子组件之间的状态同步、防抖写回和命令调度。

use dmcl_java::JavaDetails;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::app::ConfigRef;

use super::super::GameOptionGroup;
use super::custom_info::{CustomInfoMsg, CustomInfoSync};
use super::game_args::{GameArgsMsg, GameArgsSync};
use super::game_integrity::{GameIntegrityMsg, GameIntegritySync};
use super::gpu::{GpuPreferenceMsg, GpuPreferenceSync};
use super::jvm_args::{JvmArgsMsg, JvmArgsSync};
use super::jvm_compatibility::{JvmCompatibilityMsg, JvmCompatibilitySync};
use super::memory::{self, MemoryMsg, MemorySync};
use super::priority::{PriorityMsg, PrioritySync};
use super::quick_play::{QuickPlayMsg, QuickPlaySync};
use super::state::{FormState, group_subtitle};
use super::version_isolation::{VersionIsolationMsg, VersionIsolationSync};
use super::window::{WindowMsg, WindowSync};
use super::{GameOptionsCmd, GameOptionsMsg, GameOptionsPage};

impl GameOptionsPage {
    /// 视图建立后填入列表行并同步一次；此时页面还没显示，不会发起探测。
    pub(super) fn initialize(&mut self) {
        {
            let config = self.config.read();
            self.account.reload(&config, &self.form.launch);
            self.java.reload(&config, &self.form.launch);
        }
        self.sync_all();
    }

    /// 重新读取目标；会丢弃防抖队列里还没写回的改动。
    pub(super) fn reload(&mut self, sender: &ComponentSender<Self>) {
        self.cancel_flush();
        let state = self.target.load();
        let global = self.config.read().launch.clone();
        self.form.reload(state, global);
        {
            let config = self.config.read();
            self.account.reload(&config, &self.form.launch);
            self.java.reload(&config, &self.form.launch);
        }
        self.sync_all();
        self.probe_missing(sender);
    }

    pub(super) fn allow_inherit(&self) -> bool {
        self.form.allow_inherit
    }

    pub(super) fn inherited(&self, group: GameOptionGroup) -> bool {
        self.form.inherited(group)
    }

    pub(super) fn account_subtitle(&self) -> String {
        group_subtitle(
            self.form.inherited(GameOptionGroup::Account),
            self.account.label_of(&self.form.launch.account),
        )
    }

    pub(super) fn account_global_subtitle(&self) -> String {
        self.account.label_of(&self.form.global.account)
    }

    pub(super) fn java_subtitle(&self) -> String {
        group_subtitle(
            self.form.inherited(GameOptionGroup::Java),
            self.java.label_of(&self.form.launch.java),
        )
    }

    pub(super) fn java_global_subtitle(&self) -> String {
        self.java.label_of(&self.form.global.java)
    }

    pub(super) fn memory_manual_values(&self) -> (u32, u32) {
        let config = self.config.read();
        let arch = memory::java_arch(&self.form.launch, &config.java.installations);
        memory::manual_values(&self.form.launch, arch)
    }

    pub(super) fn sync_all(&self) {
        self.sync_account();
        self.sync_java();
        self.sync_version_isolation();
        self.sync_window();
        self.sync_quick_play();
        self.sync_game_integrity();
        self.sync_game_args();
        self.sync_custom_info();
        self.sync_priority();
        self.sync_gpu();
        self.sync_memory();
        self.sync_jvm_args();
        self.sync_jvm_compatibility();
    }

    pub(super) fn sync_group(&self, group: GameOptionGroup) {
        match group {
            GameOptionGroup::Account => self.sync_account(),
            GameOptionGroup::Java => self.sync_java(),
            GameOptionGroup::Window => self.sync_window(),
            GameOptionGroup::QuickPlay => self.sync_quick_play(),
            GameOptionGroup::GameIntegrity => self.sync_game_integrity(),
            GameOptionGroup::GameArgs => self.sync_game_args(),
            GameOptionGroup::CustomInfo => self.sync_custom_info(),
            GameOptionGroup::ProcessPriority => self.sync_priority(),
            GameOptionGroup::GpuPreference => self.sync_gpu(),
            GameOptionGroup::Memory => self.sync_memory(),
            GameOptionGroup::JvmArgs => self.sync_jvm_args(),
            GameOptionGroup::JvmCompatibility => self.sync_jvm_compatibility(),
            GameOptionGroup::VersionIsolation => self.sync_version_isolation(),
        }
    }

    pub(super) fn sync_account(&self) {
        self.account
            .sync(self.form.inherited(GameOptionGroup::Account));
    }

    pub(super) fn sync_java(&self) {
        let config = self.config.read();
        self.java
            .sync(&config, self.form.inherited(GameOptionGroup::Java));
    }

    pub(super) fn sync_version_isolation(&self) {
        let _ = self
            .version_isolation
            .sender()
            .send(VersionIsolationMsg::Sync(version_isolation_sync(
                &self.form,
                self.forced_version_isolation,
            )));
    }

    pub(super) fn sync_window(&self) {
        let _ = self
            .window
            .sender()
            .send(WindowMsg::Sync(window_sync(&self.form)));
    }

    pub(super) fn sync_quick_play(&self) {
        let _ = self
            .quick_play
            .sender()
            .send(QuickPlayMsg::Sync(quick_play_sync(&self.form)));
    }

    pub(super) fn sync_game_integrity(&self) {
        let _ = self
            .game_integrity
            .sender()
            .send(GameIntegrityMsg::Sync(game_integrity_sync(&self.form)));
    }

    pub(super) fn sync_game_args(&self) {
        let _ = self
            .game_args
            .sender()
            .send(GameArgsMsg::Sync(game_args_sync(&self.form)));
    }

    pub(super) fn sync_custom_info(&self) {
        let _ = self
            .custom_info
            .sender()
            .send(CustomInfoMsg::Sync(custom_info_sync(&self.form)));
    }

    pub(super) fn sync_priority(&self) {
        let _ = self
            .priority
            .sender()
            .send(PriorityMsg::Sync(priority_sync(&self.form)));
    }

    pub(super) fn sync_gpu(&self) {
        let _ = self
            .gpu
            .sender()
            .send(GpuPreferenceMsg::Sync(gpu_sync(&self.form)));
    }

    pub(super) fn sync_memory(&self) {
        let _ = self
            .memory
            .sender()
            .send(MemoryMsg::Sync(Box::new(memory_sync(
                &self.form,
                &self.config,
            ))));
    }

    pub(super) fn sync_jvm_args(&self) {
        let _ = self
            .jvm_args
            .sender()
            .send(JvmArgsMsg::Sync(jvm_args_sync(&self.form)));
    }

    pub(super) fn sync_jvm_compatibility(&self) {
        let _ = self
            .jvm_compatibility
            .sender()
            .send(JvmCompatibilityMsg::Sync(jvm_compatibility_sync(
                &self.form,
            )));
    }

    pub(super) fn schedule_flush(&mut self, sender: &ComponentSender<Self>) {
        self.cancel_flush();
        let input = sender.input_sender().clone();
        self.flush = Some(glib::timeout_add_local_once(
            super::FLUSH_DELAY,
            move || {
                let _ = input.send(GameOptionsMsg::Flush);
            },
        ));
    }

    pub(super) fn cancel_flush(&mut self) {
        if let Some(source) = self.flush.take() {
            source.remove();
        }
    }

    pub(super) fn flush_pending(&mut self, sender: &ComponentSender<Self>) {
        self.cancel_flush();
        let Some(update) = self.form.take_update() else {
            return;
        };
        if let Some(task) = self.target.save(update) {
            sender.command(move |out, _shutdown| async move {
                let result = task.run().await;
                let _ = out.send(GameOptionsCmd::SaveFinished(result));
            });
        }
    }

    pub(super) fn probe_missing(&mut self, sender: &ComponentSender<Self>) {
        for path in self.java.probe_missing() {
            sender.oneshot_command(async move {
                let result = JavaDetails::probe(path.clone())
                    .await
                    .map_err(|err| format!("{err:#}"));
                GameOptionsCmd::JavaProbed { path, result }
            });
        }
    }

    pub(super) fn start_memory_timer(&mut self, sender: &ComponentSender<Self>) {
        if self.memory_timer.is_some() {
            return;
        }
        let input = sender.input_sender().clone();
        self.memory_timer = Some(glib::timeout_add_seconds_local(1, move || {
            let _ = input.send(GameOptionsMsg::RefreshAutoMemory);
            glib::ControlFlow::Continue
        }));
    }

    pub(super) fn stop_memory_timer(&mut self) {
        if let Some(source) = self.memory_timer.take() {
            source.remove();
        }
    }
}

pub(super) fn version_isolation_sync(form: &FormState, forced: bool) -> VersionIsolationSync {
    let group = GameOptionGroup::VersionIsolation;
    VersionIsolationSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.version_isolation,
        global: form.global.version_isolation,
        forced,
    }
}

pub(super) fn window_sync(form: &FormState) -> WindowSync {
    let group = GameOptionGroup::Window;
    WindowSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        fullscreen: form.launch.fullscreen,
        width: form.launch.window_width,
        height: form.launch.window_height,
        global_fullscreen: form.global.fullscreen,
        global_width: form.global.window_width,
        global_height: form.global.window_height,
    }
}

pub(super) fn quick_play_sync(form: &FormState) -> QuickPlaySync {
    let group = GameOptionGroup::QuickPlay;
    QuickPlaySync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.quick_play.clone(),
        global: form.global.quick_play.clone(),
    }
}

pub(super) fn game_integrity_sync(form: &FormState) -> GameIntegritySync {
    let group = GameOptionGroup::GameIntegrity;
    GameIntegritySync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.game_integrity,
        global: form.global.game_integrity,
    }
}

pub(super) fn game_args_sync(form: &FormState) -> GameArgsSync {
    let group = GameOptionGroup::GameArgs;
    GameArgsSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.additional_game.clone(),
        global: form.global.additional_game.clone(),
    }
}

pub(super) fn custom_info_sync(form: &FormState) -> CustomInfoSync {
    let group = GameOptionGroup::CustomInfo;
    CustomInfoSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.custom_info.clone(),
        global: form.global.custom_info.clone(),
    }
}

pub(super) fn priority_sync(form: &FormState) -> PrioritySync {
    let group = GameOptionGroup::ProcessPriority;
    PrioritySync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.process_priority,
        global: form.global.process_priority,
    }
}

pub(super) fn gpu_sync(form: &FormState) -> GpuPreferenceSync {
    let group = GameOptionGroup::GpuPreference;
    GpuPreferenceSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.prefer_discrete_gpu,
        global: form.global.prefer_discrete_gpu,
    }
}

pub(super) fn memory_sync(form: &FormState, config: &ConfigRef) -> MemorySync {
    let group = GameOptionGroup::Memory;
    let (launch_arch, global_arch) = {
        let config = config.read();
        (
            memory::java_arch(&form.launch, &config.java.installations),
            memory::java_arch(&form.global, &config.java.installations),
        )
    };
    MemorySync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        launch: form.launch.clone(),
        global: form.global.clone(),
        launch_arch,
        global_arch,
    }
}

pub(super) fn jvm_args_sync(form: &FormState) -> JvmArgsSync {
    let group = GameOptionGroup::JvmArgs;
    JvmArgsSync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.additional_jvm.clone(),
        global: form.global.additional_jvm.clone(),
    }
}

pub(super) fn jvm_compatibility_sync(form: &FormState) -> JvmCompatibilitySync {
    let group = GameOptionGroup::JvmCompatibility;
    JvmCompatibilitySync {
        allow_inherit: form.allow_inherit,
        inherited: form.inherited(group),
        value: form.launch.jvm_compatibility,
        global: form.global.jvm_compatibility,
    }
}
