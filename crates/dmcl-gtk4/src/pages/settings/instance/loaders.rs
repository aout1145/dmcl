//! 读取实例的补丁历史：供「调整」分组与补丁对话框展示和修改。
//!
//! 只认 Dacite 写入的 `.dmcl/patches.json`。没有补丁历史的实例（其它启动器安装的）
//! 不支持调整；历史损坏或不兼容时返回具体原因。

use std::collections::HashSet;
use std::path::Path;

use dmcl_install::LoaderKind;
use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;
use dmcl_mcpatch::{VersionJsonPatch, read_patch_history_sync};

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

/// 读取实例的 patch 历史；整合包实例、读不到或不是 Dacite 安装的实例时返回原因。
pub(crate) fn read_patch_support(root: &Path, name: &str) -> PatchSupport {
    if dmcl_modpack::is_modpack_instance(root, name) {
        return PatchSupport::Unsupported("整合包实例不支持调整加载器".to_string());
    }
    match read_patch_state(root, name) {
        Ok(state) => PatchSupport::Supported(Box::new(state)),
        Err(err) => PatchSupport::Unsupported(format!("{err:#}")),
    }
}

fn read_patch_state(root: &Path, name: &str) -> anyhow::Result<PatchState> {
    let Some(history) = read_patch_history_sync(root, name)? else {
        anyhow::bail!("此实例不是由 Dacite 创建的，无法调整补丁");
    };
    let Some(mc_version) = history.mc_version().map(str::to_string) else {
        anyhow::bail!("无法确定实例的 Minecraft 版本");
    };
    let base = history.base;
    let patches = history.applied;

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

/// 从补丁历史整理出实例当前的加载器信息。
pub(crate) fn loader_support(state: &PatchState) -> LoaderSupport {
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
        mc_version: state.mc_version.clone(),
        release_time: state.base.release_time.clone(),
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
    use dmcl_mcmeta::layout::version_json_path;
    use dmcl_mcpatch::{HISTORY_FORMAT, patch_history_path};
    use serde_json::{Value, json};

    fn root(tag: &str) -> std::path::PathBuf {
        let root = std::env::temp_dir().join(format!(
            "dmcl-instance-loaders-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(version_json_path(&root, "inst").parent().unwrap()).unwrap();
        root
    }

    fn write_version(root: &Path, document: Value) {
        std::fs::write(
            version_json_path(root, "inst"),
            serde_json::to_string(&document).unwrap(),
        )
        .unwrap();
    }

    fn write_history(root: &Path, base: Value, applied: Value) {
        let path = patch_history_path(root, "inst");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            serde_json::to_string(&json!({
                "format": HISTORY_FORMAT,
                "base": base,
                "applied": applied,
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn loader_support_at(root: &Path, name: &str) -> LoaderSupport {
        match read_patch_support(root, name) {
            PatchSupport::Supported(state) => loader_support(&state),
            PatchSupport::Unsupported(reason) => LoaderSupport::Unsupported(reason),
        }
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
        write_version(&root, json!({"id": "inst"}));
        write_history(
            &root,
            json!({"id": "1.20.1"}),
            json!([
                {"id": "forge", "name": "Forge", "version": "1.20.1-47.2.0"},
                {"id": "optifine", "name": "OptiFine", "version": "1.20.1_HD_U_I6"},
                {"id": "lwjgl2-ime-fix", "name": "LWJGL2 IME Fix", "version": dmcl_install::lwjgl2_ime_fix::PATCH_VERSION},
                {"id": "custom", "name": "Custom", "version": "1"}
            ]),
        );

        let (mc_version, loaders) = loaders(loader_support_at(&root, "inst"));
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
        write_history(
            &root,
            json!({
                "id": "1.8.9",
                "releaseTime": "2015-07-29T12:00:00+00:00"
            }),
            json!([]),
        );

        match loader_support_at(&root, "inst") {
            LoaderSupport::Supported { release_time, .. } => {
                assert_eq!(release_time.as_deref(), Some("2015-07-29T12:00:00+00:00"));
            }
            LoaderSupport::Unsupported(reason) => panic!("{reason}"),
        }

        write_history(&root, json!({"id": "1.20.1"}), json!([]));
        match loader_support_at(&root, "inst") {
            LoaderSupport::Supported { release_time, .. } => assert!(release_time.is_none()),
            LoaderSupport::Unsupported(reason) => panic!("{reason}"),
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn instances_without_history_are_unsupported() {
        let root = root("bare");
        write_version(&root, json!({"id": "inst"}));
        assert!(matches!(
            loader_support_at(&root, "inst"),
            LoaderSupport::Unsupported(_)
        ));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn broken_history_reports_the_parse_error() {
        let root = root("broken");
        let path = patch_history_path(&root, "inst");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, r#"{"format":999,"base":{},"applied":[]}"#).unwrap();
        match read_patch_support(&root, "inst") {
            PatchSupport::Unsupported(reason) => {
                assert!(reason.contains("格式版本"), "{reason}");
            }
            PatchSupport::Supported(_) => panic!("应当报告历史不兼容"),
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn duplicate_patch_ids_are_unsupported() {
        let root = root("duplicate");
        write_version(&root, json!({"id": "inst"}));
        write_history(
            &root,
            json!({"id": "1.20.1"}),
            json!([
                {"id": "fabric", "name": "Fabric", "version": "0.15.0"},
                {"id": "fabric", "name": "Fabric", "version": "0.16.0"}
            ]),
        );
        assert!(matches!(
            loader_support_at(&root, "inst"),
            LoaderSupport::Unsupported(_)
        ));
        assert!(matches!(
            read_patch_support(&root, "inst"),
            PatchSupport::Unsupported(_)
        ));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
