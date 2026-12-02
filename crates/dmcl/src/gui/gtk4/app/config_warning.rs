//! 全局配置修复提示。
//!
//! 配置加载时坏掉的项已经回退成默认值。GUI 启动后立即把修复后的配置写回文件，
//! 并把原文件备份为同目录的 `dmcl.old.json`；弹窗只说明修复结果。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use serde_json::Value;

use crate::config::{ConfigError, ConfigWarning, ConfigWarningAction};
use crate::gui::gtk4::app::config_store;

/// 配置警告卡片的全局样式。
///
/// 不用 `boxed-list`：它在滚动容器里会把列表自身的圆角/阴影露出来，看起来像四角有黑底。
/// 这里每张卡片独立圆角、无阴影，父容器保持透明。
pub(crate) const CSS: &str = "\
.dmcl-config-warning-scroll, .dmcl-config-warning-scroll > viewport { background: none; }
.dmcl-config-warning-card {
    background-color: @card_bg_color;
    color: @card_fg_color;
    border-radius: 12px;
    padding: 12px;
}";

/// 写回修复后的配置，并弹出说明结果的模态框。
pub(crate) fn repair(parent: &impl IsA<gtk::Window>, error: &ConfigError) {
    let window: gtk::Window = parent.clone().upcast();
    let warnings = error.warnings.clone();
    config_store::store().save_with_backup(move |result| match result {
        Ok(()) => show_result(&window, &warnings, true),
        Err(_) => show_result(&window, &warnings, false),
    });
}

fn show_result(parent: &gtk::Window, warnings: &[ConfigWarning], repaired: bool) {
    let body = repaired.then_some("已自动修复，原文件备份为 dmcl.old.json");
    let dialog = adw::AlertDialog::new(Some("读取配置文件时发生错误"), body);
    dialog.add_response("ok", "确定");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.set_extra_child(Some(&warning_cards(warnings)));
    dialog.present(Some(parent));
}

/// GUI 的警告主文案：GUI 会继续使用修复后的配置，所以这里说明处理结果。
pub(crate) fn warning_message(warning: &ConfigWarning) -> String {
    match &warning.action {
        ConfigWarningAction::WholeConfigDefault => "整份配置使用默认值".to_string(),
        ConfigWarningAction::InstanceFallback => "实例配置使用全局 launch".to_string(),
        ConfigWarningAction::SectionDefault { section } => {
            format!("配置段「{section}」使用默认值")
        }
        ConfigWarningAction::SectionIgnored { section } => format!("配置段「{section}」已忽略"),
        ConfigWarningAction::FieldDefault { key, value } => {
            format!("配置项「{key}」使用默认值 {}", value_text(value))
        }
        ConfigWarningAction::FieldGlobal { key, value } => {
            format!("配置项「{key}」使用全局值 {}", value_text(value))
        }
        ConfigWarningAction::FieldIgnored { key } => format!("配置项「{key}」已忽略"),
        ConfigWarningAction::FieldInvalid { key } => format!("配置项「{key}」不合法，已忽略"),
        ConfigWarningAction::Repaired { key, message } => format!("配置项「{key}」{message}"),
    }
}

/// JSON 值在文案里的显示：字符串不带引号，其余保持 JSON 形式。
fn value_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

fn warning_cards(warnings: &[ConfigWarning]) -> gtk::ScrolledWindow {
    relm4::view! {
        cards = gtk::Box {
            set_orientation: gtk::Orientation::Vertical,
            set_spacing: 8,
        },
    }

    for warning in warnings {
        let message = warning_message(warning);
        relm4::view! {
            card = gtk::Box {
                set_orientation: gtk::Orientation::Vertical,
                set_spacing: 2,
                add_css_class: "dmcl-config-warning-card",

                gtk::Label {
                    set_label: &message,
                    set_xalign: 0.0,
                    set_wrap: true,
                    set_max_width_chars: 48,
                    add_css_class: "heading",
                },

                gtk::Label {
                    set_label: &warning.reason,
                    set_xalign: 0.0,
                    set_wrap: true,
                    set_max_width_chars: 52,
                    add_css_class: "caption",
                    add_css_class: "dim-label",
                },
            }
        }
        cards.append(&card);
    }

    relm4::view! {
        scroll = gtk::ScrolledWindow {
            set_hscrollbar_policy: gtk::PolicyType::Never,
            set_max_content_height: 320,
            set_propagate_natural_height: true,
            set_child: Some(&cards),
            add_css_class: "dmcl-config-warning-scroll",
        },
    }
    scroll
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn field_defaults_are_composed_in_the_gui() {
        let warning = ConfigWarning {
            action: ConfigWarningAction::FieldDefault {
                key: "launch.window_width".to_string(),
                value: json!(854),
            },
            reason: "invalid value: integer `-1`, expected u32".to_string(),
        };

        assert_eq!(
            warning_message(&warning),
            "配置项「launch.window_width」使用默认值 854"
        );
        assert_eq!(warning.reason, "invalid value: integer `-1`, expected u32");
    }

    #[test]
    fn string_values_are_shown_without_json_quotes() {
        let warning = ConfigWarning {
            action: ConfigWarningAction::FieldDefault {
                key: "gtk4.renderer".to_string(),
                value: json!("auto"),
            },
            reason: "unknown variant".to_string(),
        };

        assert_eq!(
            warning_message(&warning),
            "配置项「gtk4.renderer」使用默认值 auto"
        );
    }
}
