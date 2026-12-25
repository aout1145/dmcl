//! 内存分组：自动分配或手动指定 Xms / Xmx。

use dmcl_launch::auto_max_memory;
use dmcl_mcmeta::os::Arch;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::config::{JavaChoice, JavaInstallations, LaunchConfig, same_java_path};
use crate::gui::gtk4::pages::settings::common::collapse_expander;

use super::state::{group_subtitle, option_selected};

/// 当前 Java 选择对应的架构：指定 Java 用配置里的架构，自动选择时用平台架构。
pub(super) fn java_arch(launch: &LaunchConfig, installations: &JavaInstallations) -> Option<Arch> {
    match &launch.java {
        JavaChoice::Selected(path) => installations
            .iter()
            .find(|java| &java.path == path || same_java_path(&java.path, path))
            .map(|java| java.arch)
            .or_else(Arch::current),
        JavaChoice::Auto => Arch::current(),
    }
}

/// 当前自动分配的内存（MiB）。
pub(super) fn auto_memory(arch: Option<Arch>) -> u32 {
    auto_max_memory(arch)
}

/// 手动设置里两个输入框应显示的值；`null` 按自动分配值补齐。
pub(super) fn manual_values(launch: &LaunchConfig, arch: Option<Arch>) -> (u32, u32) {
    let auto = auto_memory(arch);
    let max = launch.max_memory.unwrap_or(auto);
    let min = launch.min_memory.unwrap_or(max);
    (min, max)
}

pub(super) fn is_auto(launch: &LaunchConfig) -> bool {
    launch.min_memory.is_none() && launch.max_memory.is_none()
}

fn summary(launch: &LaunchConfig, arch: Option<Arch>) -> String {
    if is_auto(launch) {
        format!("自动分配（{} MiB）", auto_memory(arch))
    } else {
        let (min, max) = manual_values(launch, arch);
        format!("手动分配（Xms {min} MiB，Xmx {max} MiB）")
    }
}

#[derive(Debug, Clone)]
pub(super) struct MemorySync {
    pub allow_inherit: bool,
    pub inherited: bool,
    pub launch: LaunchConfig,
    pub global: LaunchConfig,
    pub launch_arch: Option<Arch>,
    pub global_arch: Option<Arch>,
}

#[derive(Debug)]
pub(super) enum MemoryMsg {
    Sync(Box<MemorySync>),
    AutoSelected,
    ManualSelected,
    MinChanged(u32),
    MaxChanged(u32),
}

#[derive(Debug)]
pub(super) enum MemoryOut {
    Inherit,
    ModeSelected(bool),
    Changed { min: u32, max: u32 },
}

pub(super) struct MemoryGroup {
    allow_inherit: bool,
    inherited: bool,
    launch: LaunchConfig,
    global: LaunchConfig,
    launch_arch: Option<Arch>,
    global_arch: Option<Arch>,
    /// 系统总内存（MiB）；读不到时不限制输入上限。只读一次，避免每个视图刷新都探测系统。
    system_memory: Option<u32>,
}

impl MemoryGroup {
    fn from_sync(sync: MemorySync) -> Self {
        Self {
            allow_inherit: sync.allow_inherit,
            inherited: sync.inherited,
            launch: sync.launch,
            global: sync.global,
            launch_arch: sync.launch_arch,
            global_arch: sync.global_arch,
            system_memory: system_memory_mib(),
        }
    }

    fn apply_sync(&mut self, sync: MemorySync) {
        self.allow_inherit = sync.allow_inherit;
        self.inherited = sync.inherited;
        self.launch = sync.launch;
        self.global = sync.global;
        self.launch_arch = sync.launch_arch;
        self.global_arch = sync.global_arch;
    }

    fn is_auto(&self) -> bool {
        is_auto(&self.launch)
    }

    fn auto_value(&self) -> u32 {
        auto_memory(self.launch_arch)
    }

    fn display_values(&self) -> (u32, u32) {
        if self.is_auto() {
            (self.auto_value(), self.auto_value())
        } else {
            manual_values(&self.launch, self.launch_arch)
        }
    }

    fn min_display(&self) -> u32 {
        self.display_values().0
    }

    fn max_display(&self) -> u32 {
        self.display_values().1
    }

    fn memory_upper(&self) -> u32 {
        let (min, max) = self.display_values();
        self.system_memory
            .unwrap_or(u32::MAX)
            .max(min)
            .max(max)
            .max(self.auto_value())
            .max(1)
    }

    fn auto_detail(&self) -> String {
        let auto = self.auto_value();
        if self.launch_arch == Some(Arch::X86) {
            format!("当前自动分配：{auto} MiB（32 位 Java 上限 1536 MiB）")
        } else {
            format!("当前自动分配：{auto} MiB")
        }
    }

    fn auto_selected(&self) -> bool {
        option_selected(self.inherited, self.is_auto())
    }

    fn manual_selected(&self) -> bool {
        option_selected(self.inherited, !self.is_auto())
    }

    fn subtitle(&self) -> String {
        group_subtitle(self.inherited, summary(&self.launch, self.launch_arch))
    }

    fn global_label(&self) -> String {
        summary(&self.global, self.global_arch)
    }
}

#[relm4::component(pub(super))]
impl SimpleComponent for MemoryGroup {
    type Init = MemorySync;
    type Input = MemoryMsg;
    type Output = MemoryOut;

    view! {
        adw::ExpanderRow {
            set_title: "内存",
            set_use_markup: false,
            set_show_enable_switch: false,
            #[watch]
            set_subtitle: &model.subtitle(),

            add_row = &adw::ActionRow {
                set_title: "使用全局配置",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_visible: model.allow_inherit,
                #[watch]
                set_subtitle: &model.global_label(),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.inherited,
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    let _ = sender.output(MemoryOut::Inherit);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "自动分配内存",
                set_use_markup: false,
                set_activatable: true,
                #[watch]
                set_subtitle: &model.auto_detail(),
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.auto_selected(),
                },
                connect_activated[sender] => move |row| {
                    collapse_expander(row);
                    sender.input(MemoryMsg::AutoSelected);
                },
            },

            add_row = &adw::ActionRow {
                set_title: "手动分配内存",
                set_use_markup: false,
                set_activatable: true,
                add_suffix = &gtk::Box {
                    set_orientation: gtk::Orientation::Horizontal,
                    set_spacing: 6,
                    set_valign: gtk::Align::Center,
                    gtk::Label {
                        set_label: "Xms",
                        add_css_class: "dim-label",
                    },
                    #[name(min_spin)]
                    gtk::SpinButton {
                        #[watch]
                        set_sensitive: !model.inherited,
                        #[watch]
                        set_range: (0.0, f64::from(model.memory_upper())),
                        set_climb_rate: 1.0,
                        set_increments: (1.0, 128.0),
                        set_digits: 0,
                        set_numeric: true,
                        set_width_chars: 6,
                        set_valign: gtk::Align::Center,
                        #[track = "model.min_display() != min_spin.value() as u32"]
                        #[block_signal(min_handler)]
                        set_value: f64::from(model.min_display()),
                        connect_value_changed[sender] => move |spin| {
                            sender.input(MemoryMsg::MinChanged(spin.value() as u32));
                        } @min_handler,
                    },
                    gtk::Label {
                        set_label: "Xmx",
                        add_css_class: "dim-label",
                    },
                    #[name(max_spin)]
                    gtk::SpinButton {
                        #[watch]
                        set_sensitive: !model.inherited,
                        #[watch]
                        set_range: (0.0, f64::from(model.memory_upper())),
                        set_climb_rate: 1.0,
                        set_increments: (1.0, 128.0),
                        set_digits: 0,
                        set_numeric: true,
                        set_width_chars: 6,
                        set_valign: gtk::Align::Center,
                        #[track = "model.max_display() != max_spin.value() as u32"]
                        #[block_signal(max_handler)]
                        set_value: f64::from(model.max_display()),
                        connect_value_changed[sender] => move |spin| {
                            sender.input(MemoryMsg::MaxChanged(spin.value() as u32));
                        } @max_handler,
                    },
                },
                add_suffix = &gtk::Image {
                    set_icon_name: Some("object-select-symbolic"),
                    add_css_class: "accent",
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: model.manual_selected(),
                },
                connect_activated[sender] => move |_| {
                    sender.input(MemoryMsg::ManualSelected);
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let model = Self::from_sync(init);
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            MemoryMsg::Sync(sync) => self.apply_sync(*sync),
            MemoryMsg::AutoSelected => {
                let _ = sender.output(MemoryOut::ModeSelected(true));
            }
            MemoryMsg::ManualSelected => {
                let _ = sender.output(MemoryOut::ModeSelected(false));
            }
            MemoryMsg::MinChanged(value) => {
                let (_, current_max) = self.display_values();
                let max = current_max.max(value);
                self.launch.min_memory = Some(value);
                self.launch.max_memory = Some(max);
                let _ = sender.output(MemoryOut::Changed { min: value, max });
            }
            MemoryMsg::MaxChanged(value) => {
                let (current_min, _) = self.display_values();
                let min = current_min.min(value);
                self.launch.min_memory = Some(min);
                self.launch.max_memory = Some(value);
                let _ = sender.output(MemoryOut::Changed { min, max: value });
            }
        }
    }
}

/// 系统总内存（MiB）；读不到时返回 `None`。
fn system_memory_mib() -> Option<u32> {
    let mut system = sysinfo::System::new().ok()?;
    system.refresh_memory();
    let mib = system.total_memory() / 1024 / 1024;
    u32::try_from(mib).ok().filter(|mib| *mib > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manual_values_fill_in_missing_entries() {
        let launch = LaunchConfig::default();
        let (min, max) = manual_values(&launch, None);
        assert_eq!(min, max);
        assert!(max > 0);

        let launch = LaunchConfig {
            max_memory: Some(2048),
            ..LaunchConfig::default()
        };
        assert_eq!(manual_values(&launch, None), (2048, 2048));

        let launch = LaunchConfig {
            min_memory: Some(512),
            max_memory: Some(2048),
            ..LaunchConfig::default()
        };
        assert_eq!(manual_values(&launch, None), (512, 2048));
    }

    #[test]
    fn summary_freezes_values_when_manual() {
        let launch = LaunchConfig {
            min_memory: Some(512),
            max_memory: Some(2048),
            ..LaunchConfig::default()
        };
        assert_eq!(
            summary(&launch, None),
            "手动分配（Xms 512 MiB，Xmx 2048 MiB）"
        );
    }
}
