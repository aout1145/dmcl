//! 全局配置恢复提示。
//!
//! 配置加载时出问题的字段 / 条目已经回退或丢弃，恢复前会尝试备份原文件，并把修复后的
//! 配置写回；无法恢复时写回默认配置。弹窗说明恢复结果、备份与写回结果。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;

use serde_json::Value;

use crate::config::{ConfigError, ConfigWarning, ConfigWarningAction};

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

/// 弹出说明恢复结果、备份与写回结果的模态框。
pub(crate) fn show(parent: &impl IsA<gtk::Window>, error: &ConfigError) {
    let body = recovery_summary(error);
    let dialog = adw::AlertDialog::new(Some("读取配置文件时发现问题"), Some(&body));
    dialog.add_response("ok", "确定");
    dialog.set_default_response(Some("ok"));
    dialog.set_close_response("ok");
    dialog.set_extra_child(Some(&warning_cards(&error.warnings)));
    let window: gtk::Window = parent.clone().upcast();
    dialog.present(Some(&window));
}

/// 恢复结果摘要：是否整份回退，以及原文件的备份结果。
fn recovery_summary(error: &ConfigError) -> String {
    let mut parts = Vec::new();
    if error
        .warnings
        .iter()
        .any(|warning| matches!(warning.action, ConfigWarningAction::WholeConfigDefault))
    {
        parts.push("整份配置无法使用，已使用默认值".to_string());
    } else {
        parts.push("配置加载时发现问题，已按项恢复并保留其余配置".to_string());
    }
    if let Some(summary) = backup_and_writeback_summary(error) {
        parts.push(summary);
    }
    parts.join("；")
}

/// 备份与写回结果；全局配置弹窗、实例警告框和设置页提示共用。
pub(crate) fn backup_and_writeback_summary(error: &ConfigError) -> Option<String> {
    let mut parts = Vec::new();
    match &error.backup {
        Some(Ok(backup)) => parts.push(format!("原文件备份为 {}", backup.display())),
        Some(Err(err)) => parts.push(format!("备份原文件失败：{err}，未写回修复后的配置")),
        None => {}
    }
    match &error.write_back {
        Some(Ok(())) => parts.push("修复后的配置已写回".to_string()),
        Some(Err(err)) => parts.push(format!("写回修复后的配置失败：{err}")),
        None => {}
    }
    (!parts.is_empty()).then(|| parts.join("；"))
}

/// GUI 的警告主文案。
pub(crate) fn warning_message(warning: &ConfigWarning) -> String {
    match &warning.action {
        ConfigWarningAction::WholeConfigDefault => "整份配置无法解析，使用默认值".to_string(),
        ConfigWarningAction::InstanceFallback => "实例配置使用全局 launch".to_string(),
        ConfigWarningAction::SectionDefault { section } => {
            format!("配置段「{section}」无法解析，使用默认值")
        }
        ConfigWarningAction::SectionIgnored { section } => {
            format!("配置段「{section}」已忽略")
        }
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
    use std::path::PathBuf;

    use serde_json::json;

    use super::*;

    #[test]
    fn section_resets_are_composed_in_the_gui() {
        let warning = ConfigWarning {
            action: ConfigWarningAction::SectionDefault {
                section: "launch".to_string(),
            },
            reason: "invalid value: integer `-1`, expected u32".to_string(),
        };

        assert_eq!(
            warning_message(&warning),
            "配置段「launch」无法解析，使用默认值"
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

    #[test]
    fn recovery_summary_mentions_writeback_failure() {
        let error = ConfigError {
            path: PathBuf::from("dmcl.json"),
            backup: Some(Ok(PathBuf::from("dmcl.json.bak-1"))),
            write_back: Some(Err("磁盘已满".to_string())),
            warnings: vec![ConfigWarning {
                action: ConfigWarningAction::FieldDefault {
                    key: "launch.window_width".to_string(),
                    value: json!(854),
                },
                reason: "invalid value".to_string(),
            }],
        };

        let summary = recovery_summary(&error);
        assert!(
            summary.contains("原文件备份为 dmcl.json.bak-1"),
            "{summary}"
        );
        assert!(
            summary.contains("写回修复后的配置失败：磁盘已满"),
            "{summary}"
        );
    }

    #[test]
    fn recovery_summary_mentions_backup_failure() {
        let error = ConfigError {
            path: PathBuf::from("dmcl.json"),
            backup: Some(Err("磁盘已满".to_string())),
            write_back: None,
            warnings: vec![ConfigWarning {
                action: ConfigWarningAction::FieldIgnored {
                    key: "launch.future".to_string(),
                },
                reason: "未知配置项".to_string(),
            }],
        };

        let summary = recovery_summary(&error);
        assert!(summary.contains("已按项恢复"), "{summary}");
        assert!(
            summary.contains("备份原文件失败：磁盘已满，未写回修复后的配置"),
            "{summary}"
        );
    }
}
