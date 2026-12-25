use std::path::{Path, PathBuf};
use std::time::Duration;

use dmcl_mcmeta::os::Arch;
use serde_json::json;

use super::model::account::{AccountConfig, new_account_id, normalize_account_id};
use super::model::java::JavaInstallation;
use super::*;
use crate::config::warning::WarningAction;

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
    assert_eq!(
        normalize_java_path(std::path::Path::new("/missing/./a/../bin")),
        PathBuf::from("/missing/bin")
    );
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
    let text = json!({
        "format": 2,
        "launch": { "account": "account:00000000-0000-0000-0000-000000000000" },
        "accounts": [
            { "id": valid_id, "type": "offline", "uuid": "uuid-1", "username": "A" },
            { "id": valid_id, "type": "offline", "uuid": "uuid-2", "username": "B" },
            { "id": duplicate_uuid, "type": "offline", "uuid": "uuid-1", "username": "C" },
            { "id": "bad", "type": "offline", "uuid": "uuid-3", "username": "D" },
            { "id": empty_uuid_id, "type": "offline", "uuid": "  ", "username": "E" }
        ]
    })
    .to_string();
    let (config, warnings) = parse(&text);
    assert_eq!(config.accounts.len(), 1);
    assert_eq!(config.accounts[0].username(), "A");
    assert_eq!(config.launch.account, None);
    assert!(has_warning(
        &warnings,
        "accounts[1]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "accounts[2]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "accounts[3]",
        WarningAction::Ignored
    ));
    assert!(has_warning(
        &warnings,
        "accounts[4]",
        WarningAction::Ignored
    ));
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

    let uuid = "069a79f444e94726a5befca90e38aaf5";
    config
        .update_microsoft_account(&id, "Alex".to_string(), uuid.to_string())
        .unwrap_err();
    let microsoft = AccountConfig::microsoft(uuid, "Steve");
    let microsoft_id = microsoft.id().to_string();
    config.add_account(microsoft).unwrap();
    config
        .update_microsoft_account(&microsoft_id, "Alex".to_string(), uuid.to_string())
        .unwrap();
    assert_eq!(config.account(&microsoft_id).unwrap().username(), "Alex");
    assert_eq!(config.account(&microsoft_id).unwrap().uuid(), uuid);
    assert!(config.resolve_account_id("Alex").is_ok());
    assert!(config.remove_account(&microsoft_id).is_ok());
    assert!(config.remove_account(&microsoft_id).is_err());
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
    write_instance_category(&root, name, " 整合包 ", &lock)
        .await
        .unwrap();
    assert_eq!(
        read_instance_category(&root, name).await,
        Some("整合包".to_string())
    );
    assert_eq!(
        read_instance_category_sync(&root, name),
        Some("整合包".to_string())
    );
    clear_instance_category(&root, name, &lock).await.unwrap();
    assert_eq!(read_instance_category(&root, name).await, None);
    clear_instance_category(&root, name, &lock).await.unwrap();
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
