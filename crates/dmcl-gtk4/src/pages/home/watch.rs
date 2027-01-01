//! 读取主页的已安装版本、图标与分类，并监听版本目录变化。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use dmcl_game::{VersionRef, detect_version};
use dmcl_mcmeta::layout::{installed_versions, version_dir};
use dmcl_watch::{Event, EventKind, WatchSpec, WatchTarget, Watcher};
use relm4::Sender;

use crate::widgets::instance_icon::{IconKind, InstanceIcon};
use dmcl_config::{InstanceIcon as StoredIcon, read_instance_metadata};

use super::message::{HomeCmd, InstanceEntry};

/// 读取已安装版本及各自的分类与图标；分类读取失败按未分类处理，不影响列表。
pub(super) async fn load_instances(root: &Path) -> anyhow::Result<Vec<InstanceEntry>> {
    let mut entries = Vec::new();
    for version in installed_versions(root).await? {
        let metadata = read_instance_metadata(root, &version.name).await;
        let icon = load_instance_icon(root, &version.name, metadata.icon).await;
        entries.push(InstanceEntry {
            name: version.name,
            category: metadata.category,
            icon,
        });
    }
    Ok(entries)
}

/// 显式选择的内置图标优先；`custom` 用 `logo.png`；自动图标忽略已保存的 `logo.png`。
async fn load_instance_icon(root: &Path, name: &str, stored: Option<StoredIcon>) -> InstanceIcon {
    match stored {
        Some(StoredIcon::Custom) => {
            let logo = version_dir(root, name).join("logo.png");
            if logo.is_file() {
                return InstanceIcon::File(logo);
            }
        }
        Some(icon) => {
            if let Some(kind) = IconKind::from_stored(icon) {
                return InstanceIcon::Asset(kind);
            }
        }
        None => {}
    }
    match detect_version(&VersionRef::new(root, name)).await {
        Ok(detected) => InstanceIcon::Asset(IconKind::from_detected(&detected)),
        Err(_) => InstanceIcon::Asset(IconKind::Broken),
    }
}

/// 可见版本：已安装版本保持原顺序，活动但不在目录里的版本按名字追加。
pub(super) fn visible_versions(installed: &[String], mut active: Vec<String>) -> Vec<String> {
    active.sort();
    let mut names = installed.to_vec();
    for name in active {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// 版本目录事件静默后再重新扫描；安装 / 删除一次会制造一串事件。
const WATCH_DELAY: Duration = Duration::from_millis(200);

/// 主页版本列表的监听策略。
struct VersionsWatch {
    versions: PathBuf,
}

impl WatchSpec for VersionsWatch {
    fn targets(&self) -> Vec<WatchTarget> {
        let mut targets = vec![WatchTarget::directory(self.versions.clone())];
        for version in version_dirs(&self.versions) {
            let Some(name) = version.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            targets.push(WatchTarget::file(version.join(format!("{name}.json"))));
            targets.push(WatchTarget::file(version.join("logo.png")));
            targets.push(WatchTarget::file(version.join(".dmcl").join("dmcl.json")));
        }
        targets
    }

    fn accepts(&self, event: &Event) -> bool {
        event_changes_versions(event, &self.versions)
    }
}

/// 只关心直接改变 `versions` 子项的事件：创建 / 删除 / 重命名；此外实例自己的
/// `.dmcl/dmcl.json` 变化（分类可能被手改或安装完成后写入）、`<name>/<name>.json`
/// 写入（目录到这时才算已安装版本）和 `logo.png` 写入（自定义图标）也要刷新列表。
///
/// 版本目录内部的其它文件写入、目录 metadata 变化、访问事件都不算列表变化。即使某个平台
/// 的 watcher 仍然把子目录里的事件送上来，这个过滤也能把它们挡掉。
fn event_changes_versions(event: &Event, versions: &Path) -> bool {
    let touches_versions = event
        .paths
        .iter()
        .any(|path| path == versions || path.parent() == Some(versions));
    let touches_instance_config = event
        .paths
        .iter()
        .any(|path| is_instance_config(path, versions));
    let touches_version_json = event
        .paths
        .iter()
        .any(|path| is_version_json(path, versions));
    let touches_logo = event
        .paths
        .iter()
        .any(|path| is_instance_logo(path, versions));
    if !touches_versions && !touches_instance_config && !touches_version_json && !touches_logo {
        return false;
    }
    if touches_instance_config || touches_version_json || touches_logo {
        return !matches!(event.kind, EventKind::Access);
    }
    matches!(
        event.kind,
        EventKind::Any
            | EventKind::Other
            | EventKind::Create
            | EventKind::Remove
            | EventKind::Modify
            | EventKind::Rename
            | EventKind::ModifyOther
    )
}

/// `versions/<name>/<name>.json`：没有它目录不算已安装版本，写入后列表要刷新。
fn is_version_json(path: &Path, versions: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    dir.parent() == Some(versions)
        && path.extension().is_some_and(|ext| ext == "json")
        && path.file_stem() == dir.file_name()
}

/// `versions/<name>/logo.png`：实例自定义图标，写入后磁贴要刷新。
fn is_instance_logo(path: &Path, versions: &Path) -> bool {
    path.file_name().is_some_and(|name| name == "logo.png")
        && path.parent().and_then(Path::parent) == Some(versions)
}

/// `versions/<name>/.dmcl/dmcl.json`：实例自己的配置，分类变化要反映到分组。
///
/// `.dmcl` 目录本身出现或消失时也要同步监听集合。写入时会先写同目录的
/// `.dmcl-<pid>.json.tmp` 再 rename；不同平台的 watcher 对 rename 事件给出的路径不完全
/// 一致，所以临时文件的事件也算，debounce 之后读到的是最终文件。
fn is_instance_config(path: &Path, versions: &Path) -> bool {
    let Some(dir) = path.parent() else {
        return false;
    };
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    if name == ".dmcl" {
        return dir.parent() == Some(versions);
    }
    let is_config =
        name == "dmcl.json" || (name.starts_with(".dmcl-") && name.ends_with(".json.tmp"));
    is_config
        && dir.file_name().is_some_and(|name| name == ".dmcl")
        && dir.parent().and_then(Path::parent) == Some(versions)
}

/// 监听版本目录；出现相关变更并静默后通知主页重新扫描，不做固定轮询。
pub(super) async fn watch_versions(root: PathBuf, sender: Sender<HomeCmd>) {
    let versions = root.join("versions");
    let policy = VersionsWatch { versions };
    let mut watcher = match Watcher::new(WATCH_DELAY, policy) {
        Ok(watcher) => watcher,
        Err(err) => {
            let _ = sender.send(HomeCmd::WatchFailed(err.to_string()));
            return;
        }
    };

    loop {
        match watcher.next_change().await {
            Ok(paths) => {
                dmcl_cache::FILE_HASH_CACHE.invalidate_changed(&paths);
                if sender.send(HomeCmd::VersionsChanged).is_err() {
                    break;
                }
            }
            Err(err) => {
                let _ = sender.send(HomeCmd::WatchFailed(err.to_string()));
                return;
            }
        }
    }
}

/// `versions/` 下的版本目录集合；目录不存在或读不了时为空。
fn version_dirs(versions: &Path) -> BTreeSet<PathBuf> {
    let Ok(entries) = std::fs::read_dir(versions) else {
        return BTreeSet::new();
    };
    entries
        .flatten()
        .filter_map(|entry| entry.file_type().ok()?.is_dir().then(|| entry.path()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_versions_keep_installed_order_and_append_ghosts() {
        let installed = vec!["1.20.1".to_string(), "1.21".to_string()];
        let active = vec!["1.21".to_string(), "forgotten".to_string()];
        assert_eq!(
            visible_versions(&installed, active),
            vec![
                "1.20.1".to_string(),
                "1.21".to_string(),
                "forgotten".to_string()
            ]
        );

        assert_eq!(
            visible_versions(&[], vec!["b".to_string(), "a".to_string()]),
            vec!["a".to_string(), "b".to_string()]
        );
    }

    #[tokio::test]
    async fn instance_icon_prefers_logo_and_falls_back_to_detection() {
        let root = std::env::temp_dir().join(format!("dmcl-home-icon-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let write = |name: &str, json: &str| {
            let dir = version_dir(&root, name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(format!("{name}.json")), json).unwrap();
        };

        write("custom", r#"{"id":"custom","type":"release"}"#);
        let logo = version_dir(&root, "custom").join("logo.png");
        std::fs::write(&logo, b"custom").unwrap();
        assert_eq!(
            load_instance_icon(&root, "custom", Some(StoredIcon::Custom)).await,
            InstanceIcon::File(logo)
        );

        // 旧实例没有 icon 字段时，已有 logo.png 仍解析为自定义图标。
        let custom_config = version_dir(&root, "custom").join(".dmcl");
        std::fs::create_dir_all(&custom_config).unwrap();
        std::fs::write(custom_config.join("dmcl.json"), r#"{"format":2}"#).unwrap();
        let metadata = read_instance_metadata(&root, "custom").await;
        assert_eq!(metadata.icon, Some(StoredIcon::Custom));
        assert_eq!(
            load_instance_icon(&root, "custom", metadata.icon).await,
            InstanceIcon::File(version_dir(&root, "custom").join("logo.png"))
        );

        // 显式 icon: null 表示自动，忽略残留的 logo.png。
        std::fs::write(
            custom_config.join("dmcl.json"),
            r#"{"format":2,"instance":{"icon":null}}"#,
        )
        .unwrap();
        let metadata = read_instance_metadata(&root, "custom").await;
        assert_eq!(metadata.icon, None);
        assert_eq!(
            load_instance_icon(&root, "custom", metadata.icon).await,
            InstanceIcon::Asset(IconKind::Release)
        );

        write("builtin", r#"{"id":"builtin","type":"release"}"#);
        let config_dir = version_dir(&root, "builtin").join(".dmcl");
        std::fs::create_dir_all(&config_dir).unwrap();
        std::fs::write(
            config_dir.join("dmcl.json"),
            r#"{"format":2,"instance":{"icon":"forge"}}"#,
        )
        .unwrap();
        assert_eq!(
            load_instance_icon(&root, "builtin", Some(StoredIcon::Forge)).await,
            InstanceIcon::Asset(IconKind::Forge)
        );

        write("release", r#"{"id":"release","type":"release"}"#);
        assert_eq!(
            load_instance_icon(&root, "release", None).await,
            InstanceIcon::Asset(IconKind::Release)
        );

        write("unknown", r#"{"id":"unknown"}"#);
        assert_eq!(
            load_instance_icon(&root, "unknown", None).await,
            InstanceIcon::Asset(IconKind::Broken)
        );

        write("broken", "{");
        assert_eq!(
            load_instance_icon(&root, "broken", None).await,
            InstanceIcon::Asset(IconKind::Broken)
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn version_watch_targets_cover_versions_and_instance_files() {
        let root =
            std::env::temp_dir().join(format!("dmcl-home-watch-dirs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let versions = root.join("versions");
        let configured = version_dir(&root, "configured");
        let plain = version_dir(&root, "plain");
        std::fs::create_dir_all(configured.join(".dmcl")).unwrap();
        std::fs::create_dir_all(&plain).unwrap();

        let policy = VersionsWatch {
            versions: versions.clone(),
        };
        assert_eq!(
            policy.targets(),
            vec![
                WatchTarget::directory(versions),
                WatchTarget::file(configured.join("configured.json")),
                WatchTarget::file(configured.join("logo.png")),
                WatchTarget::file(configured.join(".dmcl/dmcl.json")),
                WatchTarget::file(plain.join("plain.json")),
                WatchTarget::file(plain.join("logo.png")),
                WatchTarget::file(plain.join(".dmcl/dmcl.json")),
            ]
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn watcher_only_cares_about_direct_version_entries() {
        let versions = Path::new("/mc/versions");
        let version = versions.join("1.20.1");
        let event = |kind: EventKind, path: PathBuf| Event {
            paths: vec![path],
            kind,
        };

        assert!(event_changes_versions(
            &event(EventKind::Create, version.clone()),
            versions
        ));
        assert!(event_changes_versions(
            &event(EventKind::Rename, version.clone()),
            versions
        ));

        // 实例自己的 dmcl.json 写入（例如分类变化）要刷新分组，即使只是数据修改。
        assert!(event_changes_versions(
            &event(EventKind::ModifyData, version.join(".dmcl/dmcl.json"),),
            versions
        ));

        // 分类写入用的临时文件也接受：rename 事件在不同平台给出的路径不一样。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join(".dmcl/.dmcl-1234.json.tmp"),),
            versions
        ));

        // `.dmcl` 目录出现 / 消失要同步监听集合。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join(".dmcl")),
            versions
        ));

        // 自定义图标写入也要刷新磁贴。
        assert!(event_changes_versions(
            &event(EventKind::Create, version.join("logo.png")),
            versions
        ));

        // 版本目录内部其它文件的写入不触发列表刷新。
        assert!(!event_changes_versions(
            &event(EventKind::ModifyData, version.join("mods/example.jar")),
            versions
        ));

        // 目录 metadata 变化也不代表版本列表变化。
        assert!(!event_changes_versions(
            &event(EventKind::ModifyMetadata, version),
            versions
        ));
    }
}
