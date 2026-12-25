use std::path::{Path, PathBuf};

use dmcl_java::{JavaDetails, JavaOption};
use dmcl_mcmeta::layout::absolute;
use dmcl_mcmeta::os::Arch;

use super::state::{DialogPhase, JavaDialogAction, JavaDialogMode, JavaDialogState};
use crate::config::{JavaInstallation, normalize_java_path};

fn java(path: &Path, major: u32) -> JavaInstallation {
    JavaInstallation {
        path: path.to_path_buf(),
        major,
        arch: Arch::X86_64,
    }
}

fn details(path: &Path, major: u32) -> JavaDetails {
    JavaDetails {
        option: JavaOption {
            path: path.to_path_buf(),
            major,
            arch: Arch::X86_64,
        },
        type_: "openjdk".to_string(),
        version_str: "17.0.2".to_string(),
        vendor: "Microsoft".to_string(),
        is_jdk: true,
    }
}

/// 建一个带空 `java` 可执行文件的临时目录。
fn java_file(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("dmcl-java-dialog-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(if cfg!(windows) { "java.exe" } else { "java" });
    std::fs::write(&file, b"").unwrap();
    (dir, file)
}

fn cleanup(dir: &Path) {
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn add_starts_empty_and_disabled() {
    let state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    assert!(state.path_text().is_empty());
    assert!(state.error().is_none());
    assert!(matches!(state.phase(), DialogPhase::Idle));
    assert!(!state.can_submit());
    assert_eq!(state.confirm_label(), "添加");
}

#[test]
fn edit_uses_cached_result_and_can_save_immediately() {
    let (dir, file) = java_file("edit-ready");
    let config = java(&dir, 17);
    let cached = details(&file, 17);
    let mut state = JavaDialogState::new(
        JavaDialogMode::Edit(dir.clone()),
        Some(config),
        Some(cached),
        vec![java(&dir, 17)],
    );

    assert_eq!(
        state.path_text(),
        absolute(file.display().to_string()).display().to_string()
    );
    assert!(state.error().is_none());
    assert!(matches!(state.phase(), DialogPhase::Ready(_)));
    assert!(state.can_submit());

    match state.on_submit() {
        JavaDialogAction::Save {
            original,
            java,
            details,
        } => {
            assert_eq!(original.as_deref(), Some(dir.as_path()));
            assert_eq!(java.path, normalize_java_path(&dir));
            assert_eq!(java.major, 17);
            assert!(details.is_some());
        }
        other => panic!("expected save, got {other:?}"),
    }
    cleanup(&dir);
}

#[test]
fn probe_success_marks_ready_and_can_be_saved() {
    let (dir, file) = java_file("probe-ready");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let text = file.display().to_string();

    let action = state.on_path_changed(text);
    let JavaDialogAction::StartProbe { generation, path } = action else {
        panic!("expected probe, got {action:?}");
    };
    assert_eq!(path, absolute(file.display().to_string()));
    assert!(matches!(state.phase(), DialogPhase::Probing { .. }));
    assert!(state.error().is_none());
    assert!(!state.can_submit());

    let action = state.on_probe_finished(generation, Ok(details(&file, 17)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().is_none());
    match state.phase() {
        DialogPhase::Ready(detected) => {
            let details = detected.details.as_ref().expect("应带完整探测结果");
            assert_eq!(details.version_str, "17.0.2");
        }
        other => panic!("expected ready, got {other:?}"),
    }
    assert!(state.can_submit());

    let action = state.on_submit();
    assert!(matches!(action, JavaDialogAction::Save { .. }));
    cleanup(&dir);
}

#[test]
fn path_changed_starts_probe_and_advances_generation() {
    let (dir, file) = java_file("path-changed");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };

    // 改到空路径：作废旧 generation 并清掉提示。
    let action = state.on_path_changed(String::new());
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().is_none());
    assert!(matches!(state.phase(), DialogPhase::Idle));
    assert!(!state.can_submit());

    // 旧探测结果回来时不能再改模型。
    let action = state.on_probe_finished(generation, Ok(details(&file, 17)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().is_none());
    assert!(matches!(state.phase(), DialogPhase::Idle));
    assert!(!state.can_submit());
    cleanup(&dir);
}

#[test]
fn stale_probe_is_discarded_after_switching_to_new_valid_path() {
    let (dir_a, file_a) = java_file("switch-a");
    let (dir_b, file_b) = java_file("switch-b");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());

    let action = state.on_path_changed(file_a.display().to_string());
    let JavaDialogAction::StartProbe {
        generation: first, ..
    } = action
    else {
        panic!("expected probe, got {action:?}");
    };
    let action = state.on_path_changed(file_b.display().to_string());
    let JavaDialogAction::StartProbe {
        generation: second, ..
    } = action
    else {
        panic!("expected probe, got {action:?}");
    };

    // 第一条路径的结果晚到：必须丢弃，仍然等第二条路径。
    let action = state.on_probe_finished(first, Ok(details(&file_a, 17)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(matches!(
        state.phase(),
        DialogPhase::Probing { generation, .. } if *generation == second
    ));
    assert!(!state.can_submit());

    let action = state.on_probe_finished(second, Ok(details(&file_b, 21)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().is_none());
    assert!(state.can_submit());
    match state.on_submit() {
        JavaDialogAction::Save { java, .. } => {
            assert_eq!(java.path, normalize_java_path(&dir_b));
            assert_eq!(java.major, 21);
        }
        other => panic!("expected save, got {other:?}"),
    }
    cleanup(&dir_a);
    cleanup(&dir_b);
}

#[test]
fn focus_left_only_probes_when_path_is_not_tracked() {
    let (dir, file) = java_file("focus");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());

    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };
    // 正在探测同一路径：焦点离开不重复发起。
    assert!(matches!(state.on_focus_left(), JavaDialogAction::None));

    // 探测失败回到 Idle：焦点离开应重新发起探测。
    state.on_probe_finished(generation, Err("坏了".to_string()));
    assert!(matches!(
        state.on_focus_left(),
        JavaDialogAction::StartProbe { .. }
    ));

    let mut ready = JavaDialogState::new(
        JavaDialogMode::Edit(dir.clone()),
        Some(java(&dir, 17)),
        Some(details(&file, 17)),
        vec![java(&dir, 17)],
    );
    assert!(matches!(ready.on_focus_left(), JavaDialogAction::None));
    cleanup(&dir);
}

#[test]
fn in_flight_probe_is_reused_and_auto_saves_only_once() {
    let (dir, file) = java_file("auto-save");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };

    // 探测过程中回车：复用当前探测，只记下完成后自动保存。
    assert!(matches!(state.on_submit(), JavaDialogAction::None));
    let action = state.on_probe_finished(generation, Ok(details(&file, 17)));
    match action {
        JavaDialogAction::Save { java, .. } => assert_eq!(java.path, normalize_java_path(&dir)),
        other => panic!("expected save, got {other:?}"),
    }

    // 结果已经消费：再次提交返回正常的保存，而不是重复触发自动保存。
    let action = state.on_submit();
    assert!(matches!(action, JavaDialogAction::Save { .. }));
    cleanup(&dir);
}

#[test]
fn auto_save_does_not_save_when_validation_fails_after_probe() {
    let (dir, file) = java_file("auto-save-invalid");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };
    assert!(matches!(state.on_submit(), JavaDialogAction::None));

    // 探测结果回来前文件被删掉：自动保存必须经过校验，不能输出 Save。
    std::fs::remove_file(&file).unwrap();
    let action = state.on_probe_finished(generation, Ok(details(&file, 17)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().unwrap().contains("不存在"));
    assert!(matches!(state.phase(), DialogPhase::Ready(_)));
    assert!(!state.can_submit());
    cleanup(&dir);
}

#[test]
fn unusable_probe_result_keeps_submit_disabled() {
    let (dir, file) = java_file("unusable");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };

    let action = state.on_probe_finished(generation, Ok(details(&file, 0)));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().unwrap().contains("无法确定"));
    assert!(matches!(state.phase(), DialogPhase::Idle));
    assert!(!state.can_submit());
    cleanup(&dir);
}

#[test]
fn failed_probe_keeps_submit_disabled_and_shows_error() {
    let (dir, file) = java_file("probe-failed");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(file.display().to_string());
    let JavaDialogAction::StartProbe { generation, .. } = action else {
        panic!("expected probe, got {action:?}");
    };

    let action = state.on_probe_finished(generation, Err("坏了".to_string()));
    assert!(matches!(action, JavaDialogAction::None));
    assert!(!state.can_submit());
    assert!(state.error().unwrap().contains("坏了"));
    assert!(matches!(state.phase(), DialogPhase::Idle));

    let action = state.on_submit();
    assert!(matches!(action, JavaDialogAction::StartProbe { .. }));
    cleanup(&dir);
}

#[test]
fn rejects_missing_files_and_directories() {
    let missing =
        std::env::temp_dir().join(format!("dmcl-java-dialog-missing-{}", std::process::id()));
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());
    let action = state.on_path_changed(missing.display().to_string());
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().unwrap().contains("不存在"));
    assert!(!state.can_submit());

    let (dir, _) = java_file("is-dir");
    let action = state.on_path_changed(dir.display().to_string());
    assert!(matches!(action, JavaDialogAction::None));
    assert!(state.error().unwrap().contains("不是文件"));
    cleanup(&dir);
}

#[test]
fn rejects_paths_used_by_another_java() {
    let (dir, file) = java_file("duplicate");
    let existing = vec![java(&dir, 17)];
    let state = JavaDialogState::new(
        JavaDialogMode::Edit(dir.clone()),
        Some(java(&dir, 17)),
        None,
        existing,
    );
    // 编辑同名条目时，自己的路径不算冲突。
    assert!(state.can_submit());

    let mut add_state = JavaDialogState::new(JavaDialogMode::Add, None, None, vec![java(&dir, 17)]);
    let action = add_state.on_path_changed(file.display().to_string());
    assert!(matches!(action, JavaDialogAction::None));
    assert!(add_state.error().unwrap().contains("另一个 Java"));
    assert!(!add_state.can_submit());
    cleanup(&dir);
}

#[test]
fn picker_and_browse_derive_initial_folder_from_current_path() {
    let (dir, file) = java_file("picker");
    let mut state = JavaDialogState::new(JavaDialogMode::Add, None, None, Vec::new());

    let action = state.on_browse();
    assert!(matches!(action, JavaDialogAction::OpenFilePicker { .. }));

    let action = state.on_path_picked(file.display().to_string());
    assert!(matches!(action, JavaDialogAction::StartProbe { .. }));
    assert_eq!(
        state.path_text(),
        absolute(file.display().to_string()).display().to_string()
    );
    let JavaDialogAction::OpenFilePicker { initial_folder } = state.on_browse() else {
        panic!("expected picker");
    };
    assert_eq!(initial_folder.as_deref(), Some(dir.as_path()));
    cleanup(&dir);
}

#[test]
fn missing_file_cannot_be_saved_even_with_stale_detected() {
    let (dir, file) = java_file("removed");
    let config = java(&dir, 17);
    let cached = details(&file, 17);
    std::fs::remove_file(&file).unwrap();
    let state = JavaDialogState::new(
        JavaDialogMode::Edit(dir.clone()),
        Some(config),
        Some(cached),
        Vec::new(),
    );
    assert!(!state.can_submit());
    cleanup(&dir);
}

#[test]
fn search_message_reports_added_and_invalid_counts() {
    assert_eq!(super::search_message(0, 0, 0), "没有找到已安装的 Java。");
    assert_eq!(
        super::search_message(0, 0, 2),
        "没有找到已安装的 Java，2 个配置条目失效。"
    );
    assert_eq!(
        super::search_message(3, 1, 0),
        "找到 3 个 Java，新增 1 个。"
    );
    assert_eq!(
        super::search_message(3, 1, 2),
        "找到 3 个 Java，新增 1 个，2 个配置条目失效。"
    );
}
