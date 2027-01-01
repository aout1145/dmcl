use std::path::{Path, PathBuf};
use std::time::Duration;

use dmcl_mcmeta::layout::absolute;
use dmcl_mcmeta::os::Arch;
use serde_json::json;

use super::model::account::{AccountConfig, new_account_id, normalize_account_id};
use super::model::java::JavaInstallation;
use super::*;
use crate::warning::WarningAction;

fn parse(text: &str) -> (Config, Vec<ConfigWarning>) {
    Config::parse(text)
}

fn has_warning(warnings: &[ConfigWarning], path: &str, action: WarningAction) -> bool {
    warnings
        .iter()
        .any(|warning| warning.path.as_deref() == Some(path) && warning.action == action)
}

fn temp_java_dir(label: &str) -> PathBuf {
    let dir = temp_dir(label);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn java(path: &Path, major: u32) -> JavaInstallation {
    JavaInstallation {
        path: path.to_path_buf(),
        major,
        arch: Arch::X86_64,
    }
}

fn test_uuid(value: u128) -> String {
    uuid::Uuid::from_u128(value).to_string()
}

#[test]
fn default_config_uses_the_grouped_v2_schema() {
    let value = serde_json::to_value(Config::default()).unwrap();
    assert_eq!(value["format"], 2);
    for section in [
        "launcher",
        "minecraft",
        "java",
        "accounts",
        "launch",
        "download",
        "gtk4",
    ] {
        assert!(
            value.get(section).is_some(),
            "缺少配置段 {section}: {value}"
        );
    }
    assert!(value.get("javas").is_none());
    assert!(value.get("minecraft_roots").is_none());
    assert_eq!(value["minecraft"]["roots"][0]["name"], "官方启动器");
    assert_eq!(value["minecraft"]["roots"][0]["default"], true);
    assert_eq!(value["java"]["installer"], "autoselect");
    assert!(value["download"].get("java").is_none());
    assert!(value["download"].get("content_download_mode").is_none());
}

#[test]
fn v1_config_is_reset_to_default_with_a_whole_config_warning() {
    let (config, warnings) = parse(r#"{"format":1,"launch":{"window_width":1200}}"#);
    assert_eq!(config.format, CONFIG_FORMAT);
    assert_eq!(config.launch.window_width, 854);
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].path, None);
    assert_eq!(warnings[0].action, WarningAction::Defaulted);
}

#[tokio::test]
async fn loading_an_old_config_backs_it_up_and_writes_the_defaults() {
    let dir = temp_dir("old-format-load");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("dmcl.json");
    std::fs::create_dir_all(&dir).unwrap();
    let old = r#"{"format":1,"launch":{"window_width":1200}}"#;
    std::fs::write(&path, old).unwrap();

    let loaded = Config::load(Some(&path)).await;
    let error = loaded.error.expect("旧格式应产生警告");
    assert_eq!(loaded.config.launch.window_width, 854);
    assert_eq!(error.warnings[0].path, None);
    assert_eq!(error.warnings[0].action, WarningAction::Defaulted);
    let backup = error.backup.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(&backup).unwrap(), old);
    assert_eq!(error.write_back, Some(Ok(())));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(written["format"], 2);
    assert_eq!(written["launch"]["window_width"], 854);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn bad_fields_fall_back_and_unknown_items_are_ignored() {
    let text = json!({
        "format": 2,
        "launch": {
            "window_width": -1,
            "window_height": 900,
            "future_field": true
        },
        "download": { "max_retries": 7 },
        "future_section": {}
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.launch.window_width, 854);
    assert_eq!(config.launch.window_height, 900);
    assert_eq!(config.download.max_retries, 7);
    assert!(has_warning(
        &warnings,
        "launch.window_width",
        WarningAction::Defaulted
    ));
    assert!(has_warning(
        &warnings,
        "launch.future_field",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "future_section",
        WarningAction::Ignored
    ));
}

#[test]
fn roots_repair_default_flag_and_drop_invalid_or_duplicate_entries() {
    let text = json!({
        "format": 2,
        "minecraft": {
            "roots": [
                { "name": "a", "path": "/a", "default": true },
                { "name": "b", "path": "/b", "default": true },
                { "name": "a", "path": "/dup", "default": false },
                { "name": "", "path": "/empty", "default": false },
                { "name": "c", "path": "/c", "default": false }
            ]
        }
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(
        config
            .minecraft
            .roots
            .iter()
            .map(|root| (root.name.as_str(), root.default))
            .collect::<Vec<_>>(),
        [("a", true), ("b", false), ("c", false)]
    );
    assert!(has_warning(
        &warnings,
        "minecraft.roots[1].default",
        WarningAction::Repaired
    ));
    assert!(has_warning(
        &warnings,
        "minecraft.roots[2]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "minecraft.roots[3]",
        WarningAction::Ignored
    ));

    let (config, warnings) = parse(
        r#"{"format":2,"minecraft":{"roots":[{"name":"only","path":"/only","default":false}]}}"#,
    );
    assert!(config.minecraft.roots[0].default);
    assert!(has_warning(
        &warnings,
        "minecraft.roots[0].default",
        WarningAction::Repaired
    ));

    let (config, warnings) = parse(r#"{"format":2,"minecraft":{"roots":[]}}"#);
    assert_eq!(config.minecraft.roots[0].name, "官方启动器");
    assert!(config.minecraft.roots[0].default);
    assert!(has_warning(
        &warnings,
        "minecraft.roots",
        WarningAction::Repaired
    ));
}

#[test]
fn root_operations_keep_the_default_flag_and_unique_names() {
    let mut config = Config::default();
    config
        .minecraft
        .add_root("extra", PathBuf::from("/mc/extra"))
        .unwrap();
    config.minecraft.select_default("extra").unwrap();
    assert_eq!(config.minecraft.default_root_name().unwrap(), "extra");
    assert!(
        config
            .minecraft
            .add_root("extra", PathBuf::from("/x"))
            .is_err()
    );
    assert!(config.minecraft.rename_root("extra", "官方启动器").is_err());
    config.minecraft.rename_root("extra", "renamed").unwrap();
    assert_eq!(config.minecraft.default_root_name().unwrap(), "renamed");
    config.minecraft.move_root("renamed", 0).unwrap();
    assert_eq!(config.minecraft.roots[0].name, "renamed");
    assert!(config.minecraft.roots[0].default);

    config.minecraft.remove_root("renamed").unwrap();
    assert!(config.minecraft.roots[0].default);
    assert!(config.minecraft.remove_root("官方启动器").is_err());
}

#[test]
fn java_paths_are_normalized_deduplicated_and_choices_repaired() {
    let dir = temp_java_dir("normalize");
    let bin = dir.join("jdk/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let normalized = normalize_java_path(&bin);
    let text = json!({
        "format": 2,
        "java": {
            "installations": [
                { "path": dir.join("jdk/./bin"), "major": 17, "arch": "x86_64" },
                { "path": normalized, "major": 21, "arch": "x86_64" },
                { "path": "", "major": 17, "arch": "x86_64" }
            ],
            "installer": normalized
        },
        "launch": { "java": "/missing/java" }
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.java.installations.len(), 1);
    assert_eq!(config.java.installations[0].path, normalized);
    assert_eq!(config.java.installations[0].major, 17);
    assert_eq!(config.java.installer, JavaChoice::Selected(normalized));
    assert!(config.launch.java.is_auto());
    assert!(has_warning(
        &warnings,
        "java.installations[1]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "java.installations[2]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "launch.java",
        WarningAction::Repaired
    ));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn normalize_java_path_cleans_missing_paths_without_canonicalizing() {
    let base = std::env::temp_dir().join(format!("dmcl-config-missing-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let messy = base.join("a/../bin");
    assert_eq!(normalize_java_path(&messy), base.join("bin"));
}

#[test]
fn normalize_java_path_uses_the_directory_of_an_existing_executable() {
    let dir = temp_java_dir("file-input");
    let executable = dir.join(dmcl_java::JAVA_EXECUTABLE);
    std::fs::write(&executable, b"").unwrap();
    let normalized = normalize_java_path(&executable);
    assert_eq!(normalized, normalize_java_path(&dir));
    if cfg!(windows) {
        assert!(!normalized.to_string_lossy().starts_with(r"\\?\"));
    }
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn java_operations_retarget_or_clear_selections() {
    let dir = temp_java_dir("java-ops");
    let old = dir.join("old");
    let new = dir.join("new");
    let other = dir.join("other");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::create_dir_all(&new).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let old = normalize_java_path(&old);
    let new = normalize_java_path(&new);
    let other = normalize_java_path(&other);

    let mut config = Config::default();
    config.java.add_installation(java(&old, 17)).unwrap();
    config.java.add_installation(java(&other, 21)).unwrap();
    config.launch.java = JavaChoice::Selected(old.clone());
    config.java.installer = JavaChoice::Selected(old.clone());
    assert!(config.java.add_installation(java(&old, 17)).is_err());

    config.set_java(&old, java(&new, 17)).unwrap();
    assert_eq!(config.launch.java, JavaChoice::Selected(new.clone()));
    assert_eq!(config.java.installer, JavaChoice::Selected(new.clone()));
    config.java.move_installation(&other, 0).unwrap();
    assert_eq!(config.java.installations[0].path, other);

    config.remove_java(&new).unwrap();
    assert!(config.launch.java.is_auto());
    assert!(config.java.installer.is_auto());
    assert!(config.remove_java(&new).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn account_validation_drops_bad_ids_and_duplicates_and_repairs_selection() {
    let valid_id = new_account_id();
    let duplicate_uuid = new_account_id();
    let empty_uuid_id = new_account_id();
    assert_eq!(normalize_account_id(&valid_id), Some(valid_id.clone()));
    assert_eq!(normalize_account_id("not-an-id"), None);
    let uuid_1 = test_uuid(1);
    let uuid_2 = test_uuid(2);
    let uuid_3 = test_uuid(3);
    let bad_uuid_id = new_account_id();
    let text = json!({
        "format": 2,
        "launch": { "account": "account:00000000-0000-0000-0000-000000000000" },
        "accounts": [
            { "id": valid_id, "type": "offline", "uuid": uuid_1, "username": "A" },
            { "id": valid_id, "type": "offline", "uuid": uuid_2, "username": "B" },
            { "id": duplicate_uuid, "type": "offline", "uuid": uuid_1, "username": "C" },
            { "id": "bad", "type": "offline", "uuid": uuid_3, "username": "D" },
            { "id": empty_uuid_id, "type": "offline", "uuid": "  ", "username": "E" },
            { "id": bad_uuid_id, "type": "offline", "uuid": "not-a-uuid", "username": "F" }
        ]
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.accounts.len(), 1);
    assert_eq!(config.accounts[0].username(), "A");
    assert_eq!(config.launch.account, None);
    for index in 1..=5 {
        assert!(has_warning(
            &warnings,
            &format!("accounts[{index}]"),
            WarningAction::Ignored
        ));
    }
    assert!(has_warning(
        &warnings,
        "launch.account",
        WarningAction::Repaired
    ));
}

#[test]
fn accounts_use_stable_record_ids_for_selection_and_update() {
    let mut config = Config::default();
    let offline = AccountConfig::offline("Steve");
    let id = offline.id().to_string();
    assert!(id.starts_with("account:"));
    config.add_account(offline).unwrap();
    assert_eq!(config.launch.account.as_deref(), Some(id.as_str()));
    assert!(config.add_account(AccountConfig::offline("Steve")).is_err());

    let raw_uuid = "069A79F444E94726A5BEFCA90E38AAF5";
    let uuid = "069a79f4-44e9-4726-a5be-fca90e38aaf5";
    config
        .update_microsoft_account(&id, "Alex".to_string(), uuid.to_string())
        .unwrap_err();
    let microsoft = AccountConfig::microsoft(raw_uuid, "Steve");
    let microsoft_id = microsoft.id().to_string();
    config.add_account(microsoft).unwrap();
    assert_eq!(
        config.account(&microsoft_id).unwrap().uuid(),
        uuid,
        "uuid 应规范化为小写连字符形式"
    );
    config
        .update_microsoft_account(&microsoft_id, "Alex".to_string(), raw_uuid.to_string())
        .unwrap();
    assert_eq!(config.account(&microsoft_id).unwrap().username(), "Alex");
    assert_eq!(config.account(&microsoft_id).unwrap().uuid(), uuid);
    assert!(
        config
            .update_microsoft_account(&microsoft_id, "Alex".to_string(), "  ".to_string())
            .is_err()
    );
    assert!(
        config
            .update_microsoft_account(&microsoft_id, "Alex".to_string(), "bad".to_string())
            .is_err()
    );
    assert!(config.resolve_account_id("Alex").is_ok());
    config.move_account(&microsoft_id, 0).unwrap();
    assert_eq!(config.accounts[0].id(), microsoft_id);
    assert_eq!(
        config.launch.account.as_deref(),
        Some(id.as_str()),
        "拖动排序不改变默认账户"
    );
    assert!(config.move_account(&microsoft_id, 2).is_err());
    assert!(config.remove_account(&microsoft_id).is_ok());
    assert!(config.remove_account(&microsoft_id).is_err());
}

#[test]
fn account_uuids_are_normalized_before_duplicate_checks() {
    let id_a = new_account_id();
    let id_b = new_account_id();
    let text = json!({
        "format": 2,
        "accounts": [
            { "id": id_a, "type": "microsoft", "uuid": "069A79F4-44E9-4726-A5BE-FCA90E38AAF5", "username": "A" },
            { "id": id_b, "type": "microsoft", "uuid": "069a79f444e94726a5befca90e38aaf5", "username": "B" }
        ]
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.accounts.len(), 1);
    assert_eq!(
        config.accounts[0].uuid(),
        "069a79f4-44e9-4726-a5be-fca90e38aaf5"
    );
    assert!(has_warning(
        &warnings,
        "accounts[1]",
        WarningAction::Ignored
    ));

    let mut add = Config::default();
    add.add_account(AccountConfig::Microsoft {
        id: new_account_id(),
        uuid: "bad".to_string(),
        username: "Bad".to_string(),
    })
    .unwrap_err();
}

#[tokio::test]
async fn instance_overrides_inherit_clear_and_fall_back_and_rewrite_repairs() {
    let dir = temp_dir("instance-overrides");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    let mut config = Config::default();
    config.minecraft.roots.push(MinecraftRoot {
        name: "test".to_string(),
        path: root.clone(),
        default: true,
    });
    config.launch.max_memory = Some(3000);
    config.launch.additional_jvm = Some("-Dglobal=1".to_string());
    let account = AccountConfig::offline("Steve");
    let account_id = account.id().to_string();
    config.add_account(account).unwrap();
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = json!({
        "format": 2,
        "launch": {
            "max_memory": 4096,
            "account": null,
            "additional_jvm": null,
            "window_width": -1,
            "unknown": true
        },
        "download": {}
    })
    .to_string();
    std::fs::write(&path, &original).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(4096));
    assert_eq!(loaded.launch.account, None);
    assert_eq!(loaded.launch.additional_jvm, None);
    assert_eq!(loaded.launch.window_width, 854);
    let error = loaded.error.expect("坏字段应告警");
    assert!(has_warning(
        &error.warnings,
        "launch.window_width",
        WarningAction::FallbackGlobal
    ));
    assert!(has_warning(
        &error.warnings,
        "launch.unknown",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &error.warnings,
        "download",
        WarningAction::Ignored
    ));
    let backup = error.backup.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], 2);
    assert_eq!(document["launch"]["max_memory"], 4096);
    assert!(document["launch"]["account"].is_null());
    assert!(document["launch"]["additional_jvm"].is_null());
    assert!(document["launch"].get("window_width").is_none());
    assert!(document["launch"].get("unknown").is_none());
    assert!(document.get("download").is_none());

    // 显式清空账户与附加 JVM 参数后，引用仍有效，且再次加载没有警告。
    let reloaded = config.load_instance(&root, "1.20.1").await;
    assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
    assert_eq!(reloaded.launch.max_memory, Some(4096));
    assert_eq!(reloaded.launch.account, None);
    assert!(account_id.starts_with("account:"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn instance_invalid_account_and_java_fall_back_to_global() {
    let dir = temp_dir("instance-invalid-choices");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    let mut config = Config::default();
    let account = AccountConfig::offline("Steve");
    let account_id = account.id().to_string();
    config.add_account(account).unwrap();
    let java_dir = temp_java_dir("instance-invalid-java");
    let installation = java(&java_dir, 17);
    config.java.add_installation(installation.clone()).unwrap();
    config.launch.java = JavaChoice::Selected(installation.path.clone());
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        r#"{"format":2,"launch":{"account":"account:00000000-0000-0000-0000-000000000000","java":"/missing/java"}}"#,
    )
    .unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.account.as_deref(), Some(account_id.as_str()));
    assert_eq!(
        loaded.launch.java,
        JavaChoice::Selected(installation.path.clone())
    );
    let error = loaded.error.expect("失效引用应告警");
    assert!(has_warning(
        &error.warnings,
        "launch.account",
        WarningAction::FallbackGlobal
    ));
    assert!(has_warning(
        &error.warnings,
        "launch.java",
        WarningAction::FallbackGlobal
    ));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!({ "format": 2 }));
    std::fs::remove_dir_all(&dir).unwrap();
    std::fs::remove_dir_all(&java_dir).unwrap();
}

#[tokio::test]
async fn old_instance_format_resets_to_default_with_backup() {
    let dir = temp_dir("instance-old-format");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = r#"{"format":1,"launch":{"max_memory":4096}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(3000));
    let error = loaded.error.expect("旧实例格式应告警");
    assert_eq!(error.warnings[0].path, None);
    assert_eq!(error.warnings[0].action, WarningAction::FallbackGlobal);
    let backup = error.backup.unwrap().unwrap();
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!({ "format": 2 }));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn instance_category_round_trips_and_clears() {
    let dir = temp_dir("instance-category");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    let name = "1.20.1";
    std::fs::create_dir_all(root.join("versions").join(name)).unwrap();
    let lock = dmcl_game::InstanceLock::acquire(&dmcl_game::VersionRef::new(
        root.clone(),
        name.to_string(),
    ))
    .await;
    set_instance_category(&root, name, " 整合包 ", &lock)
        .await
        .unwrap();
    assert_eq!(
        read_instance_metadata(&root, name).await.category,
        Some("整合包".to_string())
    );
    set_instance_category(&root, name, "  ", &lock)
        .await
        .unwrap();
    assert_eq!(read_instance_metadata(&root, name).await.category, None);
    set_instance_category(&root, name, "  ", &lock)
        .await
        .unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn instance_icon_round_trips_and_preserves_other_metadata() {
    let dir = temp_dir("instance-icon");
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    let name = "1.20.1";
    let path = instance_config_path(&root, name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"format":2,"launch":{"max_memory":4096}}"#).unwrap();
    let lock = instance_lock(&root, name).await;

    set_instance_category(&root, name, "整合包", &lock)
        .await
        .unwrap();
    for icon in [
        InstanceIcon::Custom,
        InstanceIcon::Release,
        InstanceIcon::Snapshot,
        InstanceIcon::Old,
        InstanceIcon::Forge,
        InstanceIcon::NeoForge,
        InstanceIcon::Fabric,
        InstanceIcon::OptiFine,
    ] {
        set_instance_icon(&root, name, icon, &lock).await.unwrap();
        let metadata = read_instance_metadata(&root, name).await;
        assert_eq!(metadata.category.as_deref(), Some("整合包"));
        assert_eq!(metadata.icon, Some(icon));
    }

    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["instance"]["icon"], "optifine");
    assert_eq!(document["launch"]["max_memory"], 4096);

    set_instance_icon(&root, name, InstanceIcon::Custom, &lock)
        .await
        .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["instance"]["icon"], "custom");

    // `null` 表示自动，即使 logo.png 还在也不再当作自定义。
    let logo = dmcl_mcmeta::layout::version_dir(&root, name).join("logo.png");
    std::fs::write(&logo, b"logo").unwrap();
    assert_eq!(
        read_instance_metadata(&root, name).await.icon,
        Some(InstanceIcon::Custom)
    );
    clear_instance_icon(&root, name, &lock).await.unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document["instance"]["icon"].is_null());
    assert!(logo.is_file());
    let metadata = read_instance_metadata(&root, name).await;
    assert_eq!(metadata.category.as_deref(), Some("整合包"));
    assert_eq!(metadata.icon, None);

    // 旧实例没有 icon 字段时，已有 logo.png 仍按自定义图标处理。
    let legacy_path = instance_config_path(&root, "legacy");
    std::fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
    std::fs::write(&legacy_path, r#"{"format":2}"#).unwrap();
    std::fs::create_dir_all(dmcl_mcmeta::layout::version_dir(&root, "legacy")).unwrap();
    let legacy_logo = dmcl_mcmeta::layout::version_dir(&root, "legacy").join("logo.png");
    std::fs::write(&legacy_logo, b"legacy").unwrap();
    assert_eq!(
        read_instance_metadata(&root, "legacy").await.icon,
        Some(InstanceIcon::Custom)
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn download_options_and_curseforge_key_follow_the_config() {
    let mut config = Config::default();
    config.download.max_connections = 8;
    config.download.max_active_files = 4;
    config.download.max_workers = 2;
    config.download.chunk_threshold_mib = 2;
    config.download.chunk_size_mib = 1;
    config.download.max_retries = 5;
    config.download.retry_base_delay_ms = 250;
    config.download.retry_max_delay_ms = 8_000;
    let options = config.download_options();
    assert_eq!(options.max_connections, 8);
    assert_eq!(options.max_active_files, 4);
    assert_eq!(options.max_workers, 2);
    assert_eq!(options.chunk_threshold, 2 * 1024 * 1024);
    assert_eq!(options.chunk_size, 1024 * 1024);
    assert_eq!(options.max_retries, 5);
    assert_eq!(options.retry_base_delay, Duration::from_millis(250));
    assert_eq!(options.retry_max_delay, Duration::from_millis(8_000));

    let mut download = DownloadConfig::default();
    assert_eq!(download.curseforge_api_key(), None);
    download.curseforge_api_key = Some("  key  ".to_string());
    assert_eq!(download.curseforge_api_key(), Some("key"));
    download.curseforge_api_key = Some("   ".to_string());
    assert_eq!(download.curseforge_api_key(), None);
}

#[test]
fn install_options_use_the_java_section_installer() {
    let mut config = Config::default();
    config.java.installer = JavaChoice::Selected(PathBuf::from("/jdk"));
    let source = config.download_source();
    let options = config
        .install_options(source, std::path::Path::new("/mc"))
        .unwrap();
    assert_eq!(options.root_path, PathBuf::from("/mc"));
}

#[tokio::test]
async fn configuration_round_trips_through_a_file() {
    let dir = temp_dir("roundtrip");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("dmcl.json");

    let mut config = Config::default();
    let account = AccountConfig::offline("Steve");
    let account_id = account.id().to_string();
    let account_uuid = account.uuid().to_string();
    config.add_account(account).unwrap();
    config.download.mirror = dmcl_mirror::MirrorPolicy::MirrorFirst;
    config.download.skip_music = true;
    config
        .minecraft
        .add_root("test", PathBuf::from("mc-root"))
        .unwrap();
    config.minecraft.select_default("test").unwrap();

    std::fs::create_dir_all(&dir).unwrap();
    config.save_to(&path).await.unwrap();
    let loaded = Config::load(Some(&path)).await;
    assert!(loaded.error.is_none(), "{:?}", loaded.error);
    let loaded = loaded.config;
    assert_eq!(loaded.accounts.len(), 1);
    assert_eq!(loaded.accounts[0].id(), account_id);
    assert_eq!(loaded.accounts[0].uuid(), account_uuid);
    assert_eq!(loaded.accounts[0].username(), "Steve");
    assert_eq!(loaded.launch.account.as_deref(), Some(account_id.as_str()));
    assert_eq!(
        loaded.download.mirror,
        dmcl_mirror::MirrorPolicy::MirrorFirst
    );
    assert!(loaded.download.skip_music);
    assert_eq!(
        loaded.minecraft.root_path("test").unwrap(),
        absolute("mc-root")
    );
    // 根目录路径按原样保存，不因读取改写成绝对路径。
    assert_eq!(
        loaded
            .minecraft
            .roots
            .iter()
            .find(|root| root.name == "test")
            .unwrap()
            .path,
        PathBuf::from("mc-root")
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_broken_section_is_backed_up_and_other_sections_survive() {
    let dir = temp_dir("recovery-backup");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    let original = r#"{
        "format": 2,
        "launch": {"window_width": -1},
        "download": {"max_connections": 8}
    }"#;
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load(Some(&path)).await;

    assert_eq!(loaded.config.launch.window_width, 854);
    assert_eq!(loaded.config.download.max_connections, 8);
    let error = loaded.error.as_ref().expect("应当有恢复警告");
    assert!(has_warning(
        &error.warnings,
        "launch.window_width",
        WarningAction::Defaulted
    ));
    let backup = error
        .backup
        .as_ref()
        .expect("应当尝试备份")
        .as_ref()
        .expect("备份应当成功");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], CONFIG_FORMAT);
    assert_eq!(document["launch"]["window_width"], 854);
    assert_eq!(document["download"]["max_connections"], 8);

    let loaded = Config::load(Some(&path)).await;
    assert!(loaded.error.is_none(), "{:?}", loaded.error);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn repaired_selection_is_also_backed_up() {
    let dir = temp_dir("selection-backup");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    let original = r#"{"format":2,"launch":{"account":"missing"}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load(Some(&path)).await;

    assert!(loaded.config.launch.account.is_none());
    let error = loaded.error.as_ref().expect("应当有修复警告");
    assert!(has_warning(
        &error.warnings,
        "launch.account",
        WarningAction::Repaired
    ));
    let backup = error
        .backup
        .as_ref()
        .expect("应当尝试备份")
        .as_ref()
        .expect("备份应当成功");
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], CONFIG_FORMAT);
    assert!(document["launch"]["account"].is_null());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn loading_a_compatible_file_does_not_create_a_backup() {
    let dir = temp_dir("no-backup");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    std::fs::write(&path, r#"{"format":2,"download":{"max_connections":8}}"#).unwrap();

    let loaded = Config::load(Some(&path)).await;

    assert!(loaded.error.is_none(), "{:?}", loaded.error);
    assert_eq!(loaded.config.download.max_connections, 8);
    let backups: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().contains(".bak-"))
        .collect();
    assert!(backups.is_empty(), "不应生成备份：{backups:?}");

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_sync_matches_load() {
    let dir = temp_dir("sync");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("dmcl.json");

    let mut config = Config::default();
    config
        .minecraft
        .add_root("test", PathBuf::from("mc-root"))
        .unwrap();
    config.minecraft.select_default("test").unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    config.save_to_sync(&path).unwrap();

    let loaded = Config::load_sync(Some(&path));
    assert!(loaded.error.is_none(), "{:?}", loaded.error);
    assert_eq!(
        loaded.config.minecraft.root_path("test").unwrap(),
        absolute("mc-root")
    );

    let missing = Config::load_sync(Some(&dir.join("missing.json")));
    assert!(missing.error.is_none());
    assert!(missing.config.launch.account.is_none());
    assert_eq!(
        missing.config.minecraft.default_root_name().unwrap(),
        "官方启动器"
    );
    assert_eq!(
        missing.config.minecraft.default_root_path().unwrap(),
        missing.config.minecraft.root_path("官方启动器").unwrap()
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn load_reports_problems_through_the_error_field() {
    let dir = temp_dir("bad");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("dmcl.json");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(&path, r#"{"format":2,"launch":{"window_width":-1}}"#).unwrap();

    let loaded = Config::load_sync(Some(&path));
    assert_eq!(loaded.config.launch.window_width, 854);
    let error = loaded.error.as_ref().expect("应当有警告");
    assert_eq!(error.path, path);
    assert!(error.backup.as_ref().is_some_and(Result::is_ok));
    assert_eq!(error.write_back, Some(Ok(())));
    assert_eq!(error.warnings.len(), 1);
    assert_eq!(
        error.warnings[0].path.as_deref(),
        Some("launch.window_width")
    );
    assert!(error.warnings[0].reason.contains("invalid"));

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_missing_format_is_reported_backed_up_and_written_back() {
    let dir = temp_dir("missing-format");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    let original = r#"{"download":{"max_connections":8}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load(Some(&path)).await;
    assert_eq!(loaded.config.download.max_connections, 8);
    let error = loaded.error.as_ref().expect("应当报告缺少格式版本");
    assert!(has_warning(
        &error.warnings,
        "format",
        WarningAction::Repaired
    ));
    let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let rewritten: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(rewritten.format, CONFIG_FORMAT);
    assert_eq!(rewritten.download.max_connections, 8);

    let reloaded = Config::load(Some(&path)).await;
    assert!(reloaded.error.is_none(), "{:?}", reloaded.error);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn unparseable_or_invalid_utf8_config_falls_back_to_default_and_writes_back() {
    let dir = temp_dir("default-writeback");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");

    for original in [b"{\"launch\":".to_vec(), vec![0xff, 0xfe, 0x00]] {
        std::fs::write(&path, &original).unwrap();
        let loaded = Config::load(Some(&path)).await;
        assert_eq!(
            loaded.config.launch.window_width,
            Config::default().launch.window_width
        );
        let error = loaded.error.as_ref().expect("应当报告无法解析");
        let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), original);
        assert_eq!(error.write_back, Some(Ok(())));
        let rewritten: Config =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(rewritten.format, CONFIG_FORMAT);

        let reloaded = Config::load(Some(&path)).await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_newer_format_is_reported_and_backed_up() {
    let dir = temp_dir("newer-format");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    let original = r#"{"format":3,"download":{"max_connections":8}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load(Some(&path)).await;

    assert_eq!(
        loaded.config.download.max_connections,
        Config::default().download.max_connections
    );
    let error = loaded.error.as_ref().expect("应当报告格式不兼容");
    assert!(error.warnings[0].reason.contains("格式版本"));
    assert_eq!(error.warnings[0].path, None);
    assert_eq!(error.warnings[0].action, WarningAction::Defaulted);
    let backup = error.backup.as_ref().unwrap().as_ref().unwrap();
    assert_eq!(std::fs::read_to_string(backup).unwrap(), original);
    assert_eq!(error.write_back, Some(Ok(())));
    let rewritten: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(rewritten.format, CONFIG_FORMAT);
    assert_eq!(
        rewritten.download.max_connections,
        Config::default().download.max_connections
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn backup_failure_keeps_the_original_and_skips_writeback() {
    let dir = temp_dir("backup-failure");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{}.json", "a".repeat(240)));
    let original = r#"{"format":2,"launch":{"window_width":-1}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = Config::load(Some(&path)).await;

    let error = loaded.error.as_ref().expect("应当有恢复警告");
    assert!(matches!(error.backup, Some(Err(_))), "{:?}", error.backup);
    assert!(error.write_back.is_none());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn writeback_failure_is_reported_and_keeps_the_repaired_source() {
    let dir = temp_dir("writeback-failure");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("dmcl.json");
    let original = r#"{"format":2,"launch":{"window_width":-1}}"#;
    std::fs::write(&path, original).unwrap();
    std::fs::create_dir_all(dir.join(format!("dmcl.{}.json", std::process::id()))).unwrap();

    let loaded = Config::load(Some(&path)).await;

    let error = loaded.error.as_ref().expect("应当有恢复警告");
    assert!(matches!(error.backup, Some(Ok(_))), "{:?}", error.backup);
    assert!(
        matches!(error.write_back, Some(Err(_))),
        "{:?}",
        error.write_back
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn save_is_atomic_and_leaves_no_temporary_file() {
    let dir = temp_dir("atomic");
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("dmcl.json");

    Config::default().save_to(&path).await.unwrap();

    let temp = dir.join(format!("dmcl.{}.json", std::process::id()));
    assert!(!temp.exists());
    let saved: Config = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        saved.launch.window_width,
        Config::default().launch.window_width
    );

    // 让临时文件路径先被目录占住，写入必然失败；旧文件必须保持完整。
    let original = r#"{"format":2,"launch":{"window_width":1024}}"#;
    std::fs::write(&path, original).unwrap();
    std::fs::create_dir_all(&temp).unwrap();
    assert!(Config::default().save_to(&path).await.is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(all(test, unix))]
mod unix_permissions {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(path: &Path) -> u32 {
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn save_restricts_the_directory_and_files_to_the_current_user() {
        let dir = temp_dir("permissions");
        let _ = std::fs::remove_dir_all(&dir);
        let config_dir = dir.join("dmcl");
        let path = config_dir.join("dmcl.json");
        let config = Config::default();

        config.save_to(&path).await.unwrap();
        assert_eq!(mode(&config_dir), 0o700);
        assert_eq!(mode(&path), 0o600);

        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[test]
fn gtk4_and_launcher_settings_parse_and_reject_bad_fields() {
    let (config, warnings) = parse(
        r#"{
            "format": 2,
            "gtk4": {
                "theme": "dark",
                "accent": "green",
                "font_scale": 120,
                "renderer": "vulkan",
                "window_width": 1280,
                "window_height": 800,
                "window_maximized": true
            },
            "launcher": {"update_channel": "nightly", "auto_check_updates": false}
        }"#,
    );
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.gtk4.theme, Gtk4Theme::Dark);
    assert_eq!(config.gtk4.accent, Gtk4Accent::Green);
    assert_eq!(config.gtk4.font_scale, 120);
    assert_eq!(config.gtk4.renderer, Gtk4Renderer::Vulkan);
    assert_eq!(config.gtk4.window_width, 1280);
    assert_eq!(config.gtk4.window_height, 800);
    assert!(config.gtk4.window_maximized);
    assert_eq!(config.launcher.update_channel, UpdateChannel::Nightly);
    assert!(!config.launcher.auto_check_updates);

    let (config, warnings) = parse(
        r#"{
            "format": 2,
            "gtk4": {"theme": "sepia", "accent": "green", "font_scale": 999, "renderer": "d3d12"},
            "launcher": {"update_channel": "beta", "auto_check_updates": 1}
        }"#,
    );
    assert_eq!(config.gtk4.theme, Gtk4Theme::System);
    assert_eq!(config.gtk4.accent, Gtk4Accent::Green);
    assert_eq!(config.gtk4.font_scale, 100);
    assert_eq!(config.gtk4.renderer, Gtk4Renderer::Auto);
    assert_eq!(config.launcher.update_channel, UpdateChannel::default());
    assert!(config.launcher.auto_check_updates);
    for path in [
        "gtk4.theme",
        "gtk4.font_scale",
        "gtk4.renderer",
        "launcher.update_channel",
        "launcher.auto_check_updates",
    ] {
        assert!(
            has_warning(&warnings, path, WarningAction::Defaulted),
            "缺少 {path} 的警告：{warnings:?}"
        );
    }
}

#[test]
fn memory_fields_accept_null_and_explicit_numbers() {
    let (config, warnings) =
        parse(r#"{"format":2,"launch": {"min_memory": null, "max_memory": 4096}}"#);
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(config.launch.min_memory, None);
    assert_eq!(config.launch.max_memory, Some(4096));
}

#[test]
fn root_default_warning_uses_original_file_index() {
    let text = json!({
        "format": 2,
        "minecraft": {
            "roots": [
                { "name": "", "path": "/bad", "default": false },
                { "name": "a", "path": "/a", "default": true },
                { "name": "b", "path": "/b", "default": true }
            ]
        }
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.minecraft.roots.len(), 2);
    assert!(has_warning(
        &warnings,
        "minecraft.roots[2].default",
        WarningAction::Repaired
    ));
    assert!(!has_warning(
        &warnings,
        "minecraft.roots[1].default",
        WarningAction::Repaired
    ));
}

fn temp_instance_root(label: &str) -> (PathBuf, PathBuf) {
    let dir = temp_dir(label);
    let _ = std::fs::remove_dir_all(&dir);
    let root = dir.join("mc");
    std::fs::create_dir_all(root.join("versions").join("1.20.1")).unwrap();
    (dir, root)
}

async fn instance_lock(root: &Path, name: &str) -> dmcl_game::InstanceLock {
    dmcl_game::InstanceLock::acquire(&dmcl_game::VersionRef::new(
        root.to_path_buf(),
        name.to_string(),
    ))
    .await
}

async fn set_instance_category(
    root: &Path,
    name: &str,
    category: &str,
    lock: &dmcl_game::InstanceLock,
) -> anyhow::Result<()> {
    let category = category.to_string();
    update_instance_metadata(root, name, lock, move |metadata| {
        metadata.category = Some(category);
    })
    .await
}

async fn set_instance_icon(
    root: &Path,
    name: &str,
    icon: InstanceIcon,
    lock: &dmcl_game::InstanceLock,
) -> anyhow::Result<()> {
    update_instance_metadata(root, name, lock, move |metadata| {
        metadata.icon = Some(icon);
    })
    .await
}

async fn clear_instance_icon(
    root: &Path,
    name: &str,
    lock: &dmcl_game::InstanceLock,
) -> anyhow::Result<()> {
    update_instance_metadata(root, name, lock, |metadata| {
        metadata.icon = None;
    })
    .await
}

#[tokio::test]
async fn instance_section_and_launch_partial_overrides_apply_without_rewrite() {
    let (dir, root) = temp_instance_root("instance-partial");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);
    config.launch.prefer_discrete_gpu = false;
    config.launch.additional_jvm = Some("-Dglobal=1".to_string());

    let path = instance_config_path(&root, "1.20.1");
    let text = json!({
        "format": 2,
        "instance": {"category": "整合包"},
        "launch": {
            "max_memory": 4096,
            "account": null,
            "additional_jvm": null,
            "version_isolation": false,
            "prefer_discrete_gpu": true
        }
    })
    .to_string();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, &text).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert!(loaded.error.is_none(), "{:?}", loaded.error);
    assert_eq!(loaded.launch.max_memory, Some(4096));
    assert_eq!(loaded.launch.window_width, 854);
    assert_eq!(loaded.launch.account, None);
    assert_eq!(loaded.launch.additional_jvm, None);
    assert!(!loaded.launch.version_isolation);
    assert!(loaded.launch.prefer_discrete_gpu);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    assert_eq!(
        read_instance_metadata(&root, "1.20.1").await.category,
        Some("整合包".to_string())
    );

    let sync = config.load_instance_sync(&root, "1.20.1");
    assert!(sync.error.is_none());
    assert_eq!(sync.launch.max_memory, Some(4096));
    assert_eq!(sync.launch.account, None);
    assert!(!sync.launch.version_isolation);
    assert!(sync.launch.prefer_discrete_gpu);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn modpack_instances_force_version_isolation() {
    let (dir, root) = temp_instance_root("modpack-isolation");
    let mut config = Config::default();
    config.launch.version_isolation = false;
    let path = instance_config_path(&root, "pack");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        json!({"format": 2, "launch": {"version_isolation": false}}).to_string(),
    )
    .unwrap();
    let metadata = dmcl_modpack::metadata_path(&root, "pack");
    std::fs::write(&metadata, "{}").unwrap();

    let loaded = config.load_instance(&root, "pack").await;
    assert!(loaded.error.is_none(), "{:?}", loaded.error);
    assert!(loaded.launch.version_isolation);
    let sync = config.load_instance_sync(&root, "pack");
    assert!(sync.launch.version_isolation);

    // 实例配置缺失时也按整合包强制开启。
    let other_meta = dmcl_modpack::metadata_path(&root, "other");
    std::fs::create_dir_all(other_meta.parent().unwrap()).unwrap();
    std::fs::write(&other_meta, "{}").unwrap();
    let loaded = config.load_instance(&root, "other").await;
    assert!(loaded.launch.version_isolation);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn malformed_instance_metadata_is_repaired_with_backup() {
    let (dir, root) = temp_instance_root("instance-metadata-bad");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);

    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = json!({
        "format": 2,
        "instance": {"category": 42, "icon": "unknown", "keep": true},
        "launch": {"max_memory": 4096}
    })
    .to_string();
    std::fs::write(&path, &original).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(4096));
    let error = loaded.error.as_ref().expect("坏分类应告警修复");
    assert!(has_warning(
        &error.warnings,
        "instance.category",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &error.warnings,
        "instance.icon",
        WarningAction::Ignored
    ));
    assert_eq!(
        std::fs::read_to_string(error.backup.as_ref().unwrap().as_ref().unwrap()).unwrap(),
        original
    );
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document["instance"].get("category").is_none());
    assert!(document["instance"].get("icon").is_none());
    assert_eq!(document["instance"]["keep"], true);
    assert_eq!(document["launch"]["max_memory"], 4096);
    assert_eq!(
        read_instance_metadata(&root, "1.20.1").await,
        InstanceMetadata::default()
    );

    // instance 段不是对象时整段移除，其它配置保留。
    let original = json!({
        "format": 2,
        "instance": "oops",
        "launch": {"max_memory": 2048}
    })
    .to_string();
    std::fs::write(&path, &original).unwrap();
    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(2048));
    let error = loaded.error.as_ref().expect("坏 instance 段应告警修复");
    assert!(has_warning(
        &error.warnings,
        "instance",
        WarningAction::Ignored
    ));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document.get("instance").is_none());
    assert_eq!(document["launch"]["max_memory"], 2048);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn future_instance_format_resets_launch_and_backs_up() {
    let (dir, root) = temp_instance_root("instance-future-format");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);

    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = r#"{"format":3,"launch":{"max_memory":4096},"instance":{"category":"整合包"}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(3000));
    let error = loaded.error.as_ref().expect("应当报告格式不兼容");
    assert!(error.warnings[0].reason.contains("格式版本"));
    assert_eq!(error.warnings[0].path, None);
    assert_eq!(error.warnings[0].action, WarningAction::FallbackGlobal);
    assert_eq!(
        std::fs::read_to_string(error.backup.as_ref().unwrap().as_ref().unwrap()).unwrap(),
        original
    );
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document, json!({ "format": INSTANCE_CONFIG_FORMAT }));
    assert_eq!(read_instance_metadata(&root, "1.20.1").await.category, None);

    let reloaded = config.load_instance(&root, "1.20.1").await;
    assert!(reloaded.error.is_none(), "{:?}", reloaded.error);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn unparseable_or_invalid_utf8_instance_config_is_backed_up_and_replaced() {
    let (dir, root) = temp_instance_root("instance-invalid-bytes");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();

    for original in [b"{\"launch\":".to_vec(), vec![0xff, 0xfe, 0x00]] {
        std::fs::write(&path, &original).unwrap();
        let loaded = config.load_instance(&root, "1.20.1").await;
        assert_eq!(loaded.launch.max_memory, Some(3000));
        let error = loaded.error.as_ref().expect("应当报告实例配置不可用");
        assert_eq!(error.warnings[0].path, None);
        assert_eq!(error.warnings[0].action, WarningAction::FallbackGlobal);
        assert_eq!(
            std::fs::read(error.backup.as_ref().unwrap().as_ref().unwrap()).unwrap(),
            original
        );
        assert_eq!(error.write_back, Some(Ok(())));
        let document: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(document, json!({ "format": INSTANCE_CONFIG_FORMAT }));
        let reloaded = config.load_instance(&root, "1.20.1").await;
        assert!(reloaded.error.is_none(), "{:?}", reloaded.error);
    }

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn missing_instance_format_is_repaired_with_backup() {
    let (dir, root) = temp_instance_root("instance-missing-format");
    let mut config = Config::default();
    config.launch.max_memory = Some(3000);

    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let original = r#"{"launch":{"max_memory":4096}}"#;
    std::fs::write(&path, original).unwrap();

    let loaded = config.load_instance(&root, "1.20.1").await;
    assert_eq!(loaded.launch.max_memory, Some(4096));
    let error = loaded.error.as_ref().expect("应当报告缺少格式版本");
    assert!(has_warning(
        &error.warnings,
        "format",
        WarningAction::Repaired
    ));
    assert_eq!(
        std::fs::read_to_string(error.backup.as_ref().unwrap().as_ref().unwrap()).unwrap(),
        original
    );
    assert_eq!(error.write_back, Some(Ok(())));
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], INSTANCE_CONFIG_FORMAT);
    assert_eq!(document["launch"]["max_memory"], 4096);

    let reloaded = config.load_instance(&root, "1.20.1").await;
    assert!(reloaded.error.is_none(), "{:?}", reloaded.error);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn instance_launch_writes_preserve_sections_and_validate_format() {
    let (dir, root) = temp_instance_root("instance-writes");
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(
        &path,
        r#"{
            "format": 2,
            "instance": {"category": "整合包"},
            "launch": {"max_memory": 4096, "window_width": 1000},
            "download": {"max_connections": 8}
        }"#,
    )
    .unwrap();

    let mut set = serde_json::Map::new();
    set.insert("window_height".to_string(), json!(720));
    let lock = instance_lock(&root, "1.20.1").await;
    write_instance_launch(&root, "1.20.1", set, &["max_memory"], &lock)
        .await
        .unwrap();

    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], INSTANCE_CONFIG_FORMAT);
    assert_eq!(document["instance"]["category"], "整合包");
    assert_eq!(document["download"]["max_connections"], 8);
    assert_eq!(document["launch"]["window_width"], 1000);
    assert_eq!(document["launch"]["window_height"], 720);
    assert!(document["launch"].get("max_memory").is_none());

    // 删光剩余字段后 launch 段消失，其它段保留。
    write_instance_launch(
        &root,
        "1.20.1",
        serde_json::Map::new(),
        &["window_width", "window_height"],
        &lock,
    )
    .await
    .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document.get("launch").is_none());
    assert_eq!(document["instance"]["category"], "整合包");

    // 没有可写内容时不碰文件。
    let before = std::fs::read_to_string(&path).unwrap();
    write_instance_launch(&root, "1.20.1", serde_json::Map::new(), &[], &lock)
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), before);

    // 缺少 format 的已有文件拒绝覆盖。
    let original = r#"{"launch":{"max_memory":4096}}"#;
    std::fs::write(&path, original).unwrap();
    assert!(
        set_instance_category(&root, "1.20.1", "整合包", &lock)
            .await
            .is_err()
    );
    let mut set = serde_json::Map::new();
    set.insert("window_height".to_string(), json!(720));
    assert!(
        write_instance_launch(&root, "1.20.1", set, &[], &lock)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    // 新建实例配置不受影响，直接写入当前格式。
    std::fs::remove_file(&path).unwrap();
    set_instance_category(&root, "1.20.1", "整合包", &lock)
        .await
        .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], INSTANCE_CONFIG_FORMAT);
    assert_eq!(document["instance"]["category"], "整合包");

    // 不兼容 format 拒绝覆盖。
    let original = r#"{"format":3,"launch":{"max_memory":4096}}"#;
    std::fs::write(&path, original).unwrap();
    assert!(
        set_instance_category(&root, "1.20.1", "整合包", &lock)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    // launch 段不是对象时拒绝覆盖。
    let original = r#"{"format":2,"launch":1}"#;
    std::fs::write(&path, original).unwrap();
    let mut set = serde_json::Map::new();
    set.insert("max_memory".to_string(), json!(4096));
    assert!(
        write_instance_launch(&root, "1.20.1", set, &[], &lock)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn instance_category_write_preserves_launch_and_rejects_missing_directory() {
    let (dir, root) = temp_instance_root("instance-category-write");
    let path = instance_config_path(&root, "1.20.1");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, r#"{"format":2,"launch":{"max_memory":4096}}"#).unwrap();
    let lock = instance_lock(&root, "1.20.1").await;

    set_instance_category(&root, "1.20.1", " 整合包 ", &lock)
        .await
        .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["format"], INSTANCE_CONFIG_FORMAT);
    assert_eq!(document["instance"]["category"], "整合包");
    assert_eq!(document["launch"]["max_memory"], 4096);

    // 空分类清掉已有的分类键。
    set_instance_category(&root, "1.20.1", "  ", &lock)
        .await
        .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert!(document.get("instance").is_none());
    assert_eq!(document["launch"]["max_memory"], 4096);

    // 清除分类只删分类，保留实例段里的其它字段和其它段。
    std::fs::write(
        &path,
        r#"{"format":2,"instance":{"category":"整合包","keep":1},"launch":{"max_memory":4096}}"#,
    )
    .unwrap();
    set_instance_category(&root, "1.20.1", "  ", &lock)
        .await
        .unwrap();
    let document: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(document["instance"], json!({ "keep": 1 }));
    assert_eq!(document["launch"]["max_memory"], 4096);

    // 文件不存在时清理不创建文件。
    let missing_name = "missing";
    let missing_path = instance_config_path(&root, missing_name);
    std::fs::create_dir_all(missing_path.parent().unwrap()).unwrap();
    set_instance_category(&root, missing_name, "  ", &lock)
        .await
        .unwrap();
    assert!(!missing_path.exists());

    // 不会替用户重建已不存在的实例目录。
    let gone = "gone";
    assert!(
        set_instance_category(&root, gone, "整合包", &lock)
            .await
            .is_err()
    );
    assert!(!dmcl_mcmeta::layout::version_dir(&root, gone).exists());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn java_choice_and_selection_round_trip_as_plain_strings() {
    let auto = serde_json::to_string(&JavaChoice::Auto).unwrap();
    assert_eq!(auto, r#""autoselect""#);
    assert_eq!(
        serde_json::from_str::<JavaChoice>(&auto).unwrap(),
        JavaChoice::Auto
    );

    let selection = JavaChoice::Selected(PathBuf::from("/jvm/bin"));
    let text = serde_json::to_string(&selection).unwrap();
    assert_eq!(text, r#""/jvm/bin""#);
    assert_eq!(
        serde_json::from_str::<JavaChoice>(&text).unwrap(),
        selection
    );
}

#[test]
fn stale_java_installer_selection_falls_back_to_autoselect() {
    let (config, warnings) = parse(r#"{"format":2,"java":{"installer":"/missing/java"}}"#);
    assert_eq!(config.java.installer, JavaChoice::Auto);
    assert!(has_warning(
        &warnings,
        "java.installer",
        WarningAction::Repaired
    ));
}
