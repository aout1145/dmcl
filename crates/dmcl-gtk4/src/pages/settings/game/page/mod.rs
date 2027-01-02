//! 可复用的游戏设置表单。
//!
//! 页面只编辑一份 [`LaunchConfig`]，所有写入都交给 [`GameOptionsTarget`]；全局分类和实例
//! 设置页共用这个组件。实例页多一层「使用全局配置」：选中时把字段从目标里删掉，表单里
//! 的值和输入控件的可用状态都跟着全局配置走。
//!
//! 控件改动先更新 [`FormState`]，400ms 防抖后按字段合并成一次写回。账户与 Java 列表用
//! `FactoryVecDeque`，其余分组是各自拥有展开行视图的子组件，通过 Init 快照与 `Sync` 消息
//! 从父组件单向接收状态、通过 Output 把用户动作交回父组件。

mod account;
mod custom_info;
mod game_args;
mod game_integrity;
mod gpu;
mod java;
mod jvm_args;
mod jvm_compatibility;
mod memory;
mod priority;
mod quick_play;
mod state;
mod sync;
mod version_isolation;
mod window;

use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use dmcl_java::JavaDetails;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::OneShotTimer;
use crate::app::ConfigRef;
use crate::pages::settings::common::{JavaProbeCache, collapse_expander};
use dmcl_config::{GameIntegrity, JvmCompatibility, ProcessPriority, QuickPlayTarget};

use super::{GameOptionGroup, GameOptionsTarget};

use account::AccountGroup;
use custom_info::{CustomInfoGroup, CustomInfoOut};
use game_args::{GameArgsGroup, GameArgsOut};
use game_integrity::{GameIntegrityGroup, GameIntegrityOut};
use gpu::{GpuPreferenceGroup, GpuPreferenceOut};
use java::JavaGroup;
use jvm_args::{JvmArgsGroup, JvmArgsOut};
use jvm_compatibility::{JvmCompatibilityGroup, JvmCompatibilityOut};
use memory::{MemoryGroup, MemoryOut};
use priority::{PriorityGroup, PriorityOut};
use quick_play::{QuickPlayGroup, QuickPlayOut};
use state::FormState;
use sync::{
    custom_info_sync, game_args_sync, game_integrity_sync, gpu_sync, jvm_args_sync,
    jvm_compatibility_sync, memory_sync, priority_sync, quick_play_sync, version_isolation_sync,
    window_sync,
};
use version_isolation::{VersionIsolationGroup, VersionIsolationOut};
use window::{WindowGroup, WindowOut};

/// 连续改动合并成一次写回的间隔。
pub(super) const FLUSH_DELAY: Duration = Duration::from_millis(400);

/// 游戏设置表单的初始化参数。
pub(crate) struct GameOptionsInit {
    /// 改动写到哪里：全局配置或实例覆盖层。
    pub target: Rc<dyn GameOptionsTarget>,
    /// 只读的全局配置：账户表和 Java 表是全局资源，不属于编辑目标。
    pub config: ConfigRef,
    /// 与 Java 管理页共享的探测结果缓存。
    pub cache: Rc<JavaProbeCache>,
    /// 实例页：每个选项都可以「使用全局配置」。
    pub allow_inherit: bool,
    /// 实例版本需要的 Java 大版本；只有实例页用来显示「自动选择」的实际结果。
    pub required_java_major: Option<u32>,
    /// 整合包实例强制开启版本隔离，设置项不可修改。
    pub forced_version_isolation: bool,
}

/// 游戏设置表单收到的消息。
#[derive(Debug)]
pub(crate) enum GameOptionsMsg {
    /// 页面显示出来了：重新读取目标并探测还没缓存的 Java。
    Shown,
    /// 页面隐藏了：立即提交待写改动，停止发起探测。
    Hidden,
    /// 共享配置或实例覆盖变了：重新读取目标。
    Reload,
    /// 默认 Java 选择变了。
    JavaSelected(u32),
    /// 默认账户选择变了。
    AccountSelected(u32),
    /// 窗口化尺寸预设的下标。
    WindowPresetSelected(u32),
    /// 窗口类型：false 窗口化，true 全屏。
    WindowFullscreenSelected(bool),
    /// 快速游玩目标被选中；`target` 为 `None` 表示无。
    QuickPlaySelected {
        target: Option<QuickPlayTarget>,
        value: String,
    },
    /// 快速游玩某个目标的输入框改了文本。
    QuickPlayValueChanged(QuickPlayTarget, String),
    /// 游戏完整性检查方式。
    GameIntegritySelected(GameIntegrity),
    /// 游戏参数文本变了。
    GameArgsChanged(String),
    /// 自定义信息（`--versionType`）文本变了。
    CustomInfoChanged(String),
    /// 进程优先级。
    ProcessPrioritySelected(ProcessPriority),
    /// 显卡偏好：true 优先独立显卡。
    GpuPreferenceSelected(bool),
    /// 内存模式：true 自动分配，false 手动分配。
    MemoryModeSelected(bool),
    /// 手动分配的两个内存值变了。
    MemoryChanged { min: u32, max: u32 },
    /// JVM 参数模式：true 自定义，false 默认。
    JvmArgsModeSelected(bool),
    /// 自定义 JVM 参数文本变了。
    JvmArgsChanged(String),
    /// JVM 兼容性检查方式。
    JvmCompatibilitySelected(JvmCompatibility),
    /// 版本隔离：true 开启，false 关闭。
    VersionIsolationSelected(bool),
    /// 恢复某一组字段的全局值。
    Inherit(GameOptionGroup),
    /// 实例版本需要的 Java 大版本；`None` 表示读不出来。
    RequiredJavaMajor(Option<u32>),
    /// 防抖到点，写回改动。
    Flush,
    /// 定时刷新自动分配的内存值。
    RefreshAutoMemory,
}

/// 后台命令结果。
#[derive(Debug)]
pub(crate) enum GameOptionsCmd {
    /// 某个 Java 探测结束。
    JavaProbed {
        path: PathBuf,
        result: Result<JavaDetails, String>,
    },
    /// 一次目标写盘结束。
    SaveFinished(Result<(), String>),
}

pub(crate) struct GameOptionsPage {
    target: Rc<dyn GameOptionsTarget>,
    config: ConfigRef,
    form: FormState,
    account: AccountGroup,
    java: JavaGroup,
    /// 页面当前是否可见；不可见时不发起 Java 探测，也停止刷新自动内存。
    visible: bool,
    /// 防抖计时器。
    flush: Option<OneShotTimer>,
    /// 每秒刷新自动分配内存值的计时器；只在页面可见时运行。
    memory_timer: Option<glib::SourceId>,
    forced_version_isolation: bool,

    version_isolation: Controller<VersionIsolationGroup>,
    window: Controller<WindowGroup>,
    quick_play: Controller<QuickPlayGroup>,
    game_integrity: Controller<GameIntegrityGroup>,
    game_args: Controller<GameArgsGroup>,
    custom_info: Controller<CustomInfoGroup>,
    priority: Controller<PriorityGroup>,
    gpu: Controller<GpuPreferenceGroup>,
    memory: Controller<MemoryGroup>,
    jvm_args: Controller<JvmArgsGroup>,
    jvm_compatibility: Controller<JvmCompatibilityGroup>,
}

#[relm4::component(pub(crate))]
impl Component for GameOptionsPage {
    type Init = GameOptionsInit;
    type Input = GameOptionsMsg;
    type Output = ();
    type CommandOutput = GameOptionsCmd;

    view! {
        adw::PreferencesPage {
            add = &adw::PreferencesGroup {
                set_title: "通用",
                set_description: Some("设置启动游戏时使用的账户、Java、窗口与内存。"),

                #[local_ref]
                account_expander -> adw::ExpanderRow {
                    set_title: "账户",
                    set_use_markup: false,
                    set_show_enable_switch: false,
                    #[watch]
                    set_subtitle: &model.account_subtitle(),

                    add_row = &adw::ActionRow {
                        set_title: "使用全局配置",
                        set_use_markup: false,
                        set_activatable: true,
                        #[watch]
                        set_visible: model.allow_inherit(),
                        #[watch]
                        set_subtitle: &model.account_global_subtitle(),
                        add_suffix = &gtk::Image {
                            set_icon_name: Some("object-select-symbolic"),
                            add_css_class: "accent",
                            set_valign: gtk::Align::Center,
                            #[watch]
                            set_visible: model.inherited(GameOptionGroup::Account),
                        },
                        connect_activated[input = sender.input_sender().clone()] => move |row| {
                            collapse_expander(row);
                            let _ = input.send(GameOptionsMsg::Inherit(GameOptionGroup::Account));
                        },
                    },
                },

                #[local_ref]
                java_expander -> adw::ExpanderRow {
                    set_title: "Java",
                    set_use_markup: false,
                    set_show_enable_switch: false,
                    #[watch]
                    set_subtitle: &model.java_subtitle(),

                    add_row = &adw::ActionRow {
                        set_title: "使用全局配置",
                        set_use_markup: false,
                        set_activatable: true,
                        #[watch]
                        set_visible: model.allow_inherit(),
                        #[watch]
                        set_subtitle: &model.java_global_subtitle(),
                        add_suffix = &gtk::Image {
                            set_icon_name: Some("object-select-symbolic"),
                            add_css_class: "accent",
                            set_valign: gtk::Align::Center,
                            #[watch]
                            set_visible: model.inherited(GameOptionGroup::Java),
                        },
                        connect_activated[input = sender.input_sender().clone()] => move |row| {
                            collapse_expander(row);
                            let _ = input.send(GameOptionsMsg::Inherit(GameOptionGroup::Java));
                        },
                    },
                },

                #[local_ref]
                version_isolation_widget -> adw::ExpanderRow {},
                #[local_ref]
                window_widget -> adw::ExpanderRow {},
                #[local_ref]
                memory_widget -> adw::ExpanderRow {},
            },

            add = &adw::PreferencesGroup {
                set_title: "游戏",
                set_description: Some("设置快速游玩、游戏完整性、游戏参数、自定义信息、进程优先级和显卡偏好。"),

                #[local_ref]
                quick_play_widget -> adw::ExpanderRow {},
                #[local_ref]
                game_integrity_widget -> adw::ExpanderRow {},
                #[local_ref]
                game_args_widget -> adw::ExpanderRow {},
                #[local_ref]
                custom_info_widget -> adw::ExpanderRow {},
                #[local_ref]
                priority_widget -> adw::ExpanderRow {},
                #[local_ref]
                gpu_widget -> adw::ExpanderRow {},
            },

            add = &adw::PreferencesGroup {
                set_title: "Java 虚拟机",
                set_description: Some("设置附加 JVM 参数与对所选 Java 的兼容性检查。"),

                #[local_ref]
                jvm_args_widget -> adw::ExpanderRow {},
                #[local_ref]
                jvm_compatibility_widget -> adw::ExpanderRow {},
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let GameOptionsInit {
            target,
            config,
            cache,
            allow_inherit,
            required_java_major,
            forced_version_isolation,
        } = init;
        config.subscribe(sender.input_sender(), |_| GameOptionsMsg::Reload);
        let state = target.load();
        let global = config.read().launch.clone();
        let form = FormState::new(state, global, allow_inherit);

        // Factory 列表的宿主展开行要在构造列表前创建；静态的继承行由 view! 挂上后再填充列表行。
        let account_expander = adw::ExpanderRow::new();
        let java_expander = adw::ExpanderRow::new();
        let account = AccountGroup::new(&account_expander, sender.input_sender());
        let java = JavaGroup::new(
            &java_expander,
            cache,
            sender.input_sender(),
            required_java_major,
            allow_inherit,
        );

        let input = sender.input_sender();
        let version_isolation = VersionIsolationGroup::builder()
            .launch(version_isolation_sync(&form, forced_version_isolation))
            .forward(input, |out| match out {
                VersionIsolationOut::Inherit => {
                    GameOptionsMsg::Inherit(GameOptionGroup::VersionIsolation)
                }
                VersionIsolationOut::Select(value) => {
                    GameOptionsMsg::VersionIsolationSelected(value)
                }
            });
        let window = WindowGroup::builder()
            .launch(window_sync(&form))
            .forward(input, |out| match out {
                WindowOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::Window),
                WindowOut::PresetSelected(index) => GameOptionsMsg::WindowPresetSelected(index),
                WindowOut::FullscreenSelected(fullscreen) => {
                    GameOptionsMsg::WindowFullscreenSelected(fullscreen)
                }
            });
        let quick_play = QuickPlayGroup::builder()
            .launch(quick_play_sync(&form))
            .forward(input, |out| match out {
                QuickPlayOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::QuickPlay),
                QuickPlayOut::Selected { target, value } => {
                    GameOptionsMsg::QuickPlaySelected { target, value }
                }
                QuickPlayOut::ValueChanged(target, value) => {
                    GameOptionsMsg::QuickPlayValueChanged(target, value)
                }
            });
        let game_integrity = GameIntegrityGroup::builder()
            .launch(game_integrity_sync(&form))
            .forward(input, |out| match out {
                GameIntegrityOut::Inherit => {
                    GameOptionsMsg::Inherit(GameOptionGroup::GameIntegrity)
                }
                GameIntegrityOut::Select(value) => GameOptionsMsg::GameIntegritySelected(value),
            });
        let game_args = GameArgsGroup::builder()
            .launch(game_args_sync(&form))
            .forward(input, |out| match out {
                GameArgsOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::GameArgs),
                GameArgsOut::Changed(value) => GameOptionsMsg::GameArgsChanged(value),
            });
        let custom_info = CustomInfoGroup::builder()
            .launch(custom_info_sync(&form))
            .forward(input, |out| match out {
                CustomInfoOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::CustomInfo),
                CustomInfoOut::Changed(value) => GameOptionsMsg::CustomInfoChanged(value),
            });
        let priority = PriorityGroup::builder()
            .launch(priority_sync(&form))
            .forward(input, |out| match out {
                PriorityOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::ProcessPriority),
                PriorityOut::Select(value) => GameOptionsMsg::ProcessPrioritySelected(value),
            });
        let gpu = GpuPreferenceGroup::builder()
            .launch(gpu_sync(&form))
            .forward(input, |out| match out {
                GpuPreferenceOut::Inherit => {
                    GameOptionsMsg::Inherit(GameOptionGroup::GpuPreference)
                }
                GpuPreferenceOut::Select(value) => GameOptionsMsg::GpuPreferenceSelected(value),
            });
        let memory = MemoryGroup::builder()
            .launch(memory_sync(&form, &config))
            .forward(input, |out| match out {
                MemoryOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::Memory),
                MemoryOut::ModeSelected(auto) => GameOptionsMsg::MemoryModeSelected(auto),
                MemoryOut::Changed { min, max } => GameOptionsMsg::MemoryChanged { min, max },
            });
        let jvm_args = JvmArgsGroup::builder()
            .launch(jvm_args_sync(&form))
            .forward(input, |out| match out {
                JvmArgsOut::Inherit => GameOptionsMsg::Inherit(GameOptionGroup::JvmArgs),
                JvmArgsOut::ModeSelected(custom) => GameOptionsMsg::JvmArgsModeSelected(custom),
                JvmArgsOut::Changed(value) => GameOptionsMsg::JvmArgsChanged(value),
            });
        let jvm_compatibility = JvmCompatibilityGroup::builder()
            .launch(jvm_compatibility_sync(&form))
            .forward(input, |out| match out {
                JvmCompatibilityOut::Inherit => {
                    GameOptionsMsg::Inherit(GameOptionGroup::JvmCompatibility)
                }
                JvmCompatibilityOut::Select(value) => {
                    GameOptionsMsg::JvmCompatibilitySelected(value)
                }
            });

        let version_isolation_widget = version_isolation.widget().clone();
        let window_widget = window.widget().clone();
        let quick_play_widget = quick_play.widget().clone();
        let game_integrity_widget = game_integrity.widget().clone();
        let game_args_widget = game_args.widget().clone();
        let custom_info_widget = custom_info.widget().clone();
        let priority_widget = priority.widget().clone();
        let gpu_widget = gpu.widget().clone();
        let memory_widget = memory.widget().clone();
        let jvm_args_widget = jvm_args.widget().clone();
        let jvm_compatibility_widget = jvm_compatibility.widget().clone();

        {
            let input = sender.input_sender().clone();
            root_widget.connect_map(move |_| {
                let _ = input.send(GameOptionsMsg::Shown);
            });
            let input = sender.input_sender().clone();
            root_widget.connect_unmap(move |_| {
                let _ = input.send(GameOptionsMsg::Hidden);
            });
        }

        let mut model = GameOptionsPage {
            target,
            config,
            form,
            account,
            java,
            visible: false,
            flush: None,
            memory_timer: None,
            forced_version_isolation,
            version_isolation,
            window,
            quick_play,
            game_integrity,
            game_args,
            custom_info,
            priority,
            gpu,
            memory,
            jvm_args,
            jvm_compatibility,
        };
        let widgets = view_output!();
        model.initialize();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        let sender = &sender;
        match message {
            GameOptionsMsg::Shown => self.on_shown(sender),
            GameOptionsMsg::Hidden => self.on_hidden(sender),
            GameOptionsMsg::Reload => {
                if !self.form.has_pending() {
                    self.reload(sender);
                }
            }
            GameOptionsMsg::Flush => {
                self.flush = None;
                self.flush_pending(sender);
            }
            GameOptionsMsg::RefreshAutoMemory => {
                if self.visible {
                    self.sync_memory();
                }
            }
            GameOptionsMsg::Inherit(group) => {
                if group == GameOptionGroup::VersionIsolation && self.forced_version_isolation {
                    return;
                }
                self.on_inherit(group, sender);
            }
            GameOptionsMsg::RequiredJavaMajor(required) => {
                self.java.set_required_major(required);
                self.sync_java();
            }
            GameOptionsMsg::JavaSelected(index) => self.on_java_selected(index, sender),
            GameOptionsMsg::AccountSelected(index) => self.on_account_selected(index, sender),
            GameOptionsMsg::WindowPresetSelected(index) => {
                let changed = self.form.set_window_preset(index);
                self.changed(changed, sender);
                self.sync_window();
            }
            GameOptionsMsg::WindowFullscreenSelected(fullscreen) => {
                let changed = self.form.set_window_fullscreen(fullscreen);
                self.changed(changed, sender);
                self.sync_window();
            }
            GameOptionsMsg::QuickPlaySelected { target, value } => {
                let changed = self.form.select_quick_play(target, value);
                self.changed(changed, sender);
                self.sync_quick_play();
            }
            GameOptionsMsg::QuickPlayValueChanged(target, value) => {
                let changed = self.form.change_quick_play(target, value);
                self.changed(changed, sender);
            }
            GameOptionsMsg::GameIntegritySelected(integrity) => {
                let changed = self.form.select_game_integrity(integrity);
                self.changed(changed, sender);
                self.sync_game_integrity();
            }
            GameOptionsMsg::GameArgsChanged(value) => {
                let changed = self.form.change_game_args(value);
                self.changed(changed, sender);
            }
            GameOptionsMsg::CustomInfoChanged(value) => {
                let changed = self.form.change_custom_info(value);
                self.changed(changed, sender);
            }
            GameOptionsMsg::ProcessPrioritySelected(priority) => {
                let changed = self.form.select_process_priority(priority);
                self.changed(changed, sender);
                self.sync_priority();
            }
            GameOptionsMsg::GpuPreferenceSelected(enabled) => {
                let changed = self.form.select_gpu_preference(enabled);
                self.changed(changed, sender);
                self.sync_gpu();
            }
            GameOptionsMsg::MemoryModeSelected(auto) => {
                let manual = self.memory_manual_values();
                let changed = self.form.select_memory_mode(auto, manual);
                self.changed(changed, sender);
                self.sync_memory();
            }
            GameOptionsMsg::MemoryChanged { min, max } => {
                let changed = self.form.change_memory(min, max);
                self.changed(changed, sender);
            }
            GameOptionsMsg::JvmArgsModeSelected(custom) => {
                let changed = self.form.select_jvm_args_mode(custom);
                self.changed(changed, sender);
                self.sync_jvm_args();
            }
            GameOptionsMsg::JvmArgsChanged(value) => {
                let changed = self.form.change_jvm_args(value);
                self.changed(changed, sender);
            }
            GameOptionsMsg::JvmCompatibilitySelected(compatibility) => {
                let changed = self.form.select_jvm_compatibility(compatibility);
                self.changed(changed, sender);
                self.sync_jvm_compatibility();
            }
            GameOptionsMsg::VersionIsolationSelected(enabled) => {
                if self.forced_version_isolation {
                    return;
                }
                let changed = self.form.select_version_isolation(enabled);
                self.changed(changed, sender);
                self.sync_version_isolation();
            }
        }
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        _sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            GameOptionsCmd::JavaProbed { path, result } => {
                self.java.apply_probe(&path, result);
                self.sync_java();
            }
            GameOptionsCmd::SaveFinished(result) => self.target.finish_save(result),
        }
    }

    fn shutdown(&mut self, _widgets: &mut Self::Widgets, _output: relm4::Sender<Self::Output>) {
        self.cancel_flush();
        self.stop_memory_timer();
    }
}

impl GameOptionsPage {
    fn on_shown(&mut self, sender: &ComponentSender<Self>) {
        self.visible = true;
        self.java.set_visible(true);
        self.start_memory_timer(sender);
        self.reload(sender);
    }

    fn on_hidden(&mut self, sender: &ComponentSender<Self>) {
        self.visible = false;
        self.java.set_visible(false);
        self.stop_memory_timer();
        self.flush_pending(sender);
    }

    fn on_inherit(&mut self, group: GameOptionGroup, sender: &ComponentSender<Self>) {
        let changed = self.form.inherit_group(group);
        self.changed(changed, sender);
        match group {
            GameOptionGroup::Account => {
                self.account.refresh_index(&self.form.launch);
                self.sync_account();
            }
            GameOptionGroup::Java => {
                self.java.refresh_index(&self.form.launch);
                self.sync_java();
                self.sync_memory();
            }
            _ => self.sync_group(group),
        }
    }

    fn on_java_selected(&mut self, index: u32, sender: &ComponentSender<Self>) {
        let inherited = self.form.inherited(GameOptionGroup::Java);
        if let Some(choice) = self.java.select(index, inherited) {
            self.form.set_java(choice);
            self.schedule_flush(sender);
        }
        self.sync_java();
        self.sync_memory();
    }

    fn on_account_selected(&mut self, index: u32, sender: &ComponentSender<Self>) {
        let inherited = self.form.inherited(GameOptionGroup::Account);
        if let Some(account) = self.account.select(index, inherited) {
            self.form.set_account(account);
            self.schedule_flush(sender);
        }
        self.sync_account();
    }

    fn changed(&mut self, changed: bool, sender: &ComponentSender<Self>) {
        if changed {
            self.schedule_flush(sender);
        }
    }
}
