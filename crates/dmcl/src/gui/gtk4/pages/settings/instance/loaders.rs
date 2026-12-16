//! 读取实例的 patch 历史：供加载器页与补丁页展示和修改。
//!
//! 只认 Dacite 写入的 `dmcl-patches`：`[0]` 是原版快照，其后每条带 `id` / `name` /
//! `version` 的 patch。没有 patch 历史的实例（其它启动器安装的）不支持调整。

use std::collections::HashSet;
use std::path::Path;

use dmcl_install::LoaderKind;
use dmcl_mcmeta::layout::version_json_path;
use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;
use dmcl_mcpatch::{VersionJson, VersionJsonPatch};

/// 当前已安装的一个加载器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CurrentLoader {
    pub kind: LoaderKind,
    /// 安装请求里使用的版本（Forge 是 `full_name`，OptiFine 不带 Minecraft 前缀）。
    pub id: String,
    /// 列表里显示的版本文案。
    pub label: String,
}

/// 实例能否调整加载器。
#[derive(Debug, Clone)]
pub(crate) enum LoaderSupport {
    Supported {
        mc_version: String,
        /// 目标版本的发布时间，用来判断加载器是否支持 / 能否自动安装。
        release_time: Option<String>,
        loaders: Vec<CurrentLoader>,
    },
    /// 不能调整的原因。
    Unsupported(String),
}

/// 实例当前的 patch 状态。
#[derive(Debug, Clone)]
pub(crate) struct PatchState {
    pub mc_version: String,
    /// 原版快照。
    pub base: VanillaJson,
    /// 已应用的 patch，按应用顺序排列。
    pub patches: Vec<VersionJsonPatch>,
}

/// 实例能否调整补丁。
#[derive(Debug, Clone)]
pub(crate) enum PatchSupport {
    Supported(Box<PatchState>),
    /// 不能调整的原因。
    Unsupported(String),
}

/// 读取实例的 patch 历史；读不到或不是 Dacite 安装的实例时返回原因。
pub(crate) fn read_patch_support(root: &Path, name: &str) -> PatchSupport {
    match read_patch_state(root, name) {
        Ok(state) => PatchSupport::Supported(Box::new(state)),
        Err(err) => PatchSupport::Unsupported(format!("{err:#}")),
    }
}

fn read_patch_state(root: &Path, name: &str) -> anyhow::Result<PatchState> {
    let path = version_json_path(root, name);
    let Ok(text) = std::fs::read_to_string(&path) else {
        anyhow::bail!("无法读取版本 JSON");
    };
    let Ok(document) = serde_json::from_str::<VersionJson>(&text) else {
        anyhow::bail!("无法解析版本 JSON");
    };
    if document.patches.is_empty() {
        anyhow::bail!("此实例不是由 Dacite 创建的，无法调整补丁");
    }
    let Ok(base) = document.base() else {
        anyhow::bail!("实例的 Minecraft 版本信息不完整");
    };
    let Some(mc_version) = base.id.clone().filter(|id| !id.is_empty()) else {
        anyhow::bail!("无法确定实例的 Minecraft 版本");
    };
    let Ok(patches) = document.applied_patches() else {
        anyhow::bail!("无法解析已应用的补丁");
    };

    let mut ids = HashSet::new();
    for patch in &patches {
        if patch.id.trim().is_empty() {
            anyhow::bail!("实例的补丁缺少 id");
        }
        if !ids.insert(patch.id.clone()) {
            anyhow::bail!("实例里有重复的补丁 id：{}", patch.id);
        }
    }

    Ok(PatchState {
        mc_version,
        base,
        patches,
    })
}

/// 读取实例的加载器信息；读不到或不是 Dacite 安装的实例时返回原因。
pub(crate) fn read_loader_support(root: &Path, name: &str) -> LoaderSupport {
    let state = match read_patch_state(root, name) {
        Ok(state) => state,
        Err(err) => return LoaderSupport::Unsupported(format!("{err:#}")),
    };

    let mut loaders: Vec<CurrentLoader> = Vec::new();
    for patch in &state.patches {
        let Some(kind) = LoaderKind::from_patch_id(&patch.id) else {
            continue;
        };
        if loaders.iter().any(|loader| loader.kind == kind) {
            return LoaderSupport::Unsupported(format!(
                "实例里有多个 {} patch，无法判断当前版本",
                kind.display_name()
            ));
        }
        let (id, label) = ui_version(kind, &state.mc_version, &patch.version);
        loaders.push(CurrentLoader { kind, id, label });
    }

    LoaderSupport::Supported {
        mc_version: state.mc_version,
        release_time: state.base.release_time,
        loaders,
    }
}

/// patch 里的版本 → 版本选择器用的 id / 文案。
pub(crate) fn ui_version(kind: LoaderKind, mc_version: &str, version: &str) -> (String, String) {
    match kind {
        // OptiFine 的 patch 版本是 `<mc>_<loader>`；安装请求只带 `<loader>`。
        LoaderKind::OptiFine => {
            let id = version
                .strip_prefix(&format!("{mc_version}_"))
                .unwrap_or(version)
                .to_string();
            (id.clone(), id)
        }
        // Forge 的 patch / 安装 id 都是 `full_name`；列表文案去掉 Minecraft 前缀。
        LoaderKind::Forge | LoaderKind::NeoForge => {
            let id = version.to_string();
            let label = version
                .strip_prefix(&format!("{mc_version}-"))
                .unwrap_or(version)
                .to_string();
            (id, label)
        }
        LoaderKind::Fabric => (version.to_string(), version.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::layout::version_dir;
    use serde_json::{json, Value};

    fn root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "dmcl-instance-loaders-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(version_dir(&root, "inst")).unwrap();
        root
    }

    fn write(root: &Path, document: Value) {
        std::fs::write(
            version_json_path(root, "inst"),
            serde_json::to_string(&document).unwrap(),
        )
        .unwrap();
    }

    fn loaders(support: LoaderSupport) -> (String, Vec<CurrentLoader>) {
        match support {
            LoaderSupport::Supported {
                mc_version,
                loaders,
                ..
            } => (mc_version, loaders),
            LoaderSupport::Unsupported(reason) => panic!("{reason}"),
        }
    }

    #[test]
    fn patch_versions_are_converted_to_install_ids() {
        let root = root("read");
        write(
            &root,
            json!({
                "id": "inst",
                "dmcl-patches": [
                    {"id": "1.20.1"},
                    {"id": "forge", "name": "Forge", "version": "1.20.1-47.2.0"},
                    {"id": "optifine", "name": "OptiFine", "version": "1.20.1_HD_U_I6"},
                    {"id": "lwjgl2-ime-fix", "name": "LWJGL2 IME Fix", "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION},
                    {"id": "custom", "name": "Custom", "version": "1"}
                ]
            }),
        );

        let (mc_version, loaders) = loaders(read_loader_support(&root, "inst"));
        assert_eq!(mc_version, "1.20.1");
        assert_eq!(loaders.len(), 2);
        assert_eq!(loaders[0].kind, LoaderKind::Forge);
        assert_eq!(loaders[0].id, "1.20.1-47.2.0");
        assert_eq!(loaders[0].label, "47.2.0");
        assert_eq!(loaders[1].kind, LoaderKind::OptiFine);
        assert_eq!(loaders[1].id, "HD_U_I6");

        match read_patch_support(&root, "inst") {
            PatchSupport::Supported(state) => {
                assert_eq!(state.mc_version, "1.20.1");
                assert_eq!(state.patches.len(), 4);
                assert_eq!(state.patches[2].id, "lwjgl2-ime-fix");
                assert_eq!(state.patches[2].name, "LWJGL2 IME Fix");
            }
            PatchSupport::Unsupported(reason) => panic!("{reason}"),
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn release_time_is_read_from_base() {
        let root = root("release-time");
        write(
            &root,
            json!({
                "id": "inst",
                "dmcl-patches": [
                    {
                        "id": "1.8.9",
                        "releaseTime": "2015-07-29T12:00:00+00:00"
                    }
                ]
            }),
        );

        match read_loader_support(&root, "inst") {
            LoaderSupport::Supported { release_time, .. } => {
                assert_eq!(release_time.as_deref(), Some("2015-07-29T12:00:00+00:00"));
            }
            LoaderSupport::Unsupported(reason) => panic!("{reason}"),
        }

        write(
            &root,
            json!({"id": "inst", "dmcl-patches": [{"id": "1.20.1"}]}),
        );
        match read_loader_support(&root, "inst") {
            LoaderSupport::Supported { release_time, .. } => assert!(release_time.is_none()),
            LoaderSupport::Unsupported(reason) => panic!("{reason}"),
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instances_without_patches_are_unsupported() {
        let root = root("bare");
        write(&root, json!({"id": "inst"}));
        assert!(matches!(
            read_loader_support(&root, "inst"),
            LoaderSupport::Unsupported(_)
        ));

        write(&root, json!({"id": "inst", "dmcl-patches": []}));
        assert!(matches!(
            read_loader_support(&root, "inst"),
            LoaderSupport::Unsupported(_)
        ));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn duplicate_patch_ids_are_unsupported() {
        let root = root("duplicate");
        write(
            &root,
            json!({
                "id": "inst",
                "dmcl-patches": [
                    {"id": "1.20.1"},
                    {"id": "fabric", "name": "Fabric", "version": "0.15.0"},
                    {"id": "fabric", "name": "Fabric", "version": "0.16.0"}
                ]
            }),
        );
        assert!(matches!(
            read_loader_support(&root, "inst"),
            LoaderSupport::Unsupported(_)
        ));
        assert!(matches!(
            read_patch_support(&root, "inst"),
            PatchSupport::Unsupported(_)
        ));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
