//! 版本 JSON 的读取与继承链解析。
//!
//! `versions/<name>/<name>.json` 只保留标准的 Minecraft 版本文档；Dacite 的安装历史
//! 在 [`crate::history`] 里单独存放。继承链合并只处理原版字段，历史属于叶子版本自己
//! 的 `.dmcl/`，不随继承链合并。

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use dmcl_mcmeta::layout::version_json_path;
use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;

use crate::history::{PatchHistory, read_patch_history};

/// 读一个版本 JSON 文件。
async fn read_version_file(path: &Path) -> Result<VanillaJson> {
    let text = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("无法读取 {}", path.display()))?;
    serde_json::from_str(&text).with_context(|| format!("无法解析 {}", path.display()))
}

/// 完整解析后的版本文档。
#[derive(Debug, Clone)]
pub struct ResolvedVersionJson {
    /// 合并 `inheritsFrom` 链后的原版文档。
    pub version: VanillaJson,
    /// 叶子版本的安装历史；没有历史文件时是 `None`。
    pub history: Option<PatchHistory>,
    /// 历史文件存在但无法解析时的原因；调用方应显示出来，但不阻止启动。
    pub history_error: Option<String>,
}

/// 读取版本 JSON，并沿 `inheritsFrom` 递归解析整条继承链。
///
/// 最终文档从根祖先开始，依次 merge 到叶子版本。完全解析后清空 `inheritsFrom`；
/// 如果合并结果没有 `jar`，把它设成根祖先（叶子没有父版本时保持 `None`）。
/// 补丁历史只读叶子版本的 `.dmcl/patches.json`；读不出来时记入 `history_error`。
pub async fn read_resolved_version_json(
    root_path: &Path,
    version_name: &str,
) -> Result<ResolvedVersionJson> {
    // 叶子 -> ... -> 根祖先
    let mut chain: Vec<(String, VanillaJson)> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut current = version_name.to_string();

    loop {
        if !visited.insert(current.clone()) {
            let mut names: Vec<&str> = chain.iter().map(|(name, _)| name.as_str()).collect();
            names.push(&current);
            anyhow::bail!("版本继承出现循环：{}", names.join(" -> "));
        }

        let document = read_version_file(&version_json_path(root_path, &current)).await?;
        let parent = document.inherits_from.clone();
        chain.push((current.clone(), document));

        match parent {
            Some(parent) if !parent.is_empty() => current = parent,
            _ => break,
        }
    }

    // chain 是叶子 -> 根祖先；pop 出来正好从根祖先开始。
    let (root_name, root_document) = chain
        .pop()
        .ok_or_else(|| anyhow::anyhow!("版本继承链为空"))?;
    let mut resolved = root_document;
    while let Some((_, child)) = chain.pop() {
        resolved.merge(&child);
    }

    // 完全解析后不再需要继承字段；主 jar 由 `jar` 表示。
    if resolved.jar.as_deref().is_some_and(str::is_empty) {
        resolved.jar = None;
    }
    if resolved.jar.is_none() && root_name != version_name {
        resolved.jar = Some(root_name);
    }
    resolved.inherits_from = None;

    let (history, history_error) = match read_patch_history(root_path, version_name).await {
        Ok(history) => (history, None),
        Err(err) => (None, Some(format!("{err:#}"))),
    };

    Ok(ResolvedVersionJson {
        version: resolved,
        history,
        history_error,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::history::{HISTORY_FORMAT, patch_history_path};
    use dmcl_mcmeta::vanilla::Argument;
    use std::path::PathBuf;

    fn work_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dmcl-mcpatch-resolve-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    async fn write_version(root: &Path, name: &str, value: serde_json::Value) {
        let path = version_json_path(root, name);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, serde_json::to_string(&value).unwrap())
            .await
            .unwrap();
    }

    async fn write_history(root: &Path, name: &str, value: serde_json::Value) {
        let path = patch_history_path(root, name);
        tokio::fs::create_dir_all(path.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&path, serde_json::to_string(&value).unwrap())
            .await
            .unwrap();
    }

    fn plain_arguments(arguments: Option<&Vec<Argument>>) -> Vec<String> {
        arguments
            .unwrap()
            .iter()
            .filter_map(|argument| match argument {
                Argument::Plain(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn resolves_the_whole_inheritance_chain_from_the_root_ancestor() {
        let root = work_dir("chain");
        write_version(
            &root,
            "vanilla",
            serde_json::json!({
                "id": "vanilla",
                "mainClass": "v.Main",
                "libraries": [{"name": "v:lib:1"}],
                "arguments": {"game": ["--vanilla"]},
                "downloads": {"client": {"url": "https://piston-data.mojang.com/x"}},
                "assetIndex": {"id": "5"},
                "assets": "5",
                "javaVersion": {"majorVersion": 21}
            }),
        )
        .await;
        write_version(
            &root,
            "forge",
            serde_json::json!({
                "id": "forge",
                "inheritsFrom": "vanilla",
                "libraries": [{"name": "f:lib:1"}],
                "arguments": {"game": ["--forge"]},
                "mainClass": "f.Main"
            }),
        )
        .await;
        write_version(
            &root,
            "optifine",
            serde_json::json!({
                "id": "optifine",
                "inheritsFrom": "forge",
                "libraries": [{"name": "o:lib:1"}],
                "arguments": {"game": ["--optifine"]}
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "optifine").await.unwrap();

        assert_eq!(resolved.version.main_class.as_deref(), Some("f.Main"));
        let names: Vec<&str> = resolved
            .version
            .libraries
            .iter()
            .map(|library| library.name.as_str())
            .collect();
        assert_eq!(names, ["o:lib:1", "f:lib:1", "v:lib:1"]);
        assert_eq!(
            plain_arguments(resolved.version.arguments.as_ref().unwrap().game.as_ref()),
            ["--vanilla", "--forge", "--optifine"]
        );
        assert_eq!(resolved.version.jar.as_deref(), Some("vanilla"));
        assert!(resolved.version.inherits_from.is_none());
        assert!(resolved.version.downloads.is_some());
        assert_eq!(resolved.version.asset_index_id(), "5");
        assert_eq!(resolved.version.assets.as_deref(), Some("5"));
        assert_eq!(resolved.version.required_java_major(), 21);

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn the_leaf_can_override_ancestor_fields() {
        let root = work_dir("override");
        write_version(
            &root,
            "base",
            serde_json::json!({
                "id": "base",
                "mainClass": "a.Main",
                "minecraftArguments": "--old"
            }),
        )
        .await;
        write_version(
            &root,
            "leaf",
            serde_json::json!({
                "id": "leaf",
                "inheritsFrom": "base",
                "mainClass": "b.Main",
                "minecraftArguments": "--new"
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "leaf").await.unwrap();

        assert_eq!(resolved.version.main_class.as_deref(), Some("b.Main"));
        assert_eq!(
            resolved.version.minecraft_arguments.as_deref(),
            Some("--new")
        );

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn the_same_library_key_merges_level_by_level() {
        let root = work_dir("levels");
        write_version(
            &root,
            "vanilla",
            serde_json::json!({"libraries": [{"name": "x:lib:1"}]}),
        )
        .await;
        write_version(
            &root,
            "forge",
            serde_json::json!({
                "inheritsFrom": "vanilla",
                "libraries": [{"name": "x:lib:2"}]
            }),
        )
        .await;
        write_version(
            &root,
            "optifine",
            serde_json::json!({
                "inheritsFrom": "forge",
                "libraries": [{"name": "x:lib:1"}]
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "optifine").await.unwrap();

        let names: Vec<&str> = resolved
            .version
            .libraries
            .iter()
            .map(|library| library.name.as_str())
            .collect();
        assert_eq!(names, ["x:lib:2"]);

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn an_explicit_intermediate_jar_is_kept() {
        let root = work_dir("jar");
        write_version(&root, "vanilla", serde_json::json!({"id": "vanilla"})).await;
        write_version(
            &root,
            "forge",
            serde_json::json!({"inheritsFrom": "vanilla", "jar": "forge-jar"}),
        )
        .await;
        write_version(
            &root,
            "optifine",
            serde_json::json!({"inheritsFrom": "forge"}),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "optifine").await.unwrap();

        assert_eq!(resolved.version.jar.as_deref(), Some("forge-jar"));

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn a_single_parent_is_merged_and_becomes_the_jar() {
        let root = work_dir("single");
        write_version(
            &root,
            "parent",
            serde_json::json!({
                "id": "parent",
                "mainClass": "a.Main",
                "libraries": [{"name": "a:a:1"}]
            }),
        )
        .await;
        write_version(
            &root,
            "child",
            serde_json::json!({"id": "child", "inheritsFrom": "parent"}),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "child").await.unwrap();

        assert_eq!(resolved.version.main_class.as_deref(), Some("a.Main"));
        assert_eq!(resolved.version.libraries.len(), 1);
        assert_eq!(resolved.version.jar.as_deref(), Some("parent"));
        assert!(resolved.version.inherits_from.is_none());

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn an_empty_inherits_from_means_no_parent() {
        let root = work_dir("empty-parent");
        write_version(
            &root,
            "solo",
            serde_json::json!({"id": "solo", "inheritsFrom": "", "mainClass": "m.Main"}),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "solo").await.unwrap();

        assert_eq!(resolved.version.main_class.as_deref(), Some("m.Main"));
        assert!(resolved.version.inherits_from.is_none());
        assert!(resolved.version.jar.is_none());

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn history_lives_beside_the_version_json() {
        let root = work_dir("history");
        write_version(
            &root,
            "inst",
            serde_json::json!({"id": "inst", "mainClass": "B"}),
        )
        .await;
        write_history(
            &root,
            "inst",
            serde_json::json!({
                "format": HISTORY_FORMAT,
                "base": {"id": "1.20.1", "mainClass": "A"},
                "applied": [{"id": "forge", "name": "Forge", "version": "47.2.0"}]
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "inst").await.unwrap();

        assert_eq!(resolved.version.main_class.as_deref(), Some("B"));
        let history = resolved.history.expect("应当读到补丁历史");
        assert_eq!(history.mc_version(), Some("1.20.1"));
        assert_eq!(history.applied[0].id, "forge");
        assert_eq!(history.applied[0].name, "Forge");
        assert!(resolved.history_error.is_none());

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn a_broken_history_is_reported_without_hiding_the_version() {
        let root = work_dir("broken-history");
        write_version(&root, "inst", serde_json::json!({"id": "inst"})).await;
        write_history(
            &root,
            "inst",
            serde_json::json!({"format": HISTORY_FORMAT + 1, "base": {}, "applied": []}),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "inst").await.unwrap();

        assert_eq!(resolved.version.id.as_deref(), Some("inst"));
        assert!(resolved.history.is_none());
        let error = resolved.history_error.expect("应当报告历史不兼容");
        assert!(error.contains("格式版本"), "{error}");

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn a_legacy_embedded_field_does_not_count_as_history() {
        let root = work_dir("legacy-history");
        write_version(
            &root,
            "inst",
            serde_json::json!({
                "id": "inst",
                "dmcl-patches": [{"id": "1.20.1"}]
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "inst").await.unwrap();

        assert!(resolved.history.is_none());
        assert!(resolved.history_error.is_none());

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn a_missing_parent_reports_its_path() {
        let root = work_dir("missing");
        write_version(
            &root,
            "child",
            serde_json::json!({"id": "child", "inheritsFrom": "missing"}),
        )
        .await;

        let err = read_resolved_version_json(&root, "child")
            .await
            .unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains(&version_json_path(&root, "missing").display().to_string()),
            "{message}"
        );

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }

    #[tokio::test]
    async fn a_cyclic_inheritance_reports_the_whole_chain() {
        let root = work_dir("cycle");
        write_version(
            &root,
            "a",
            serde_json::json!({"id": "a", "inheritsFrom": "b"}),
        )
        .await;
        write_version(
            &root,
            "b",
            serde_json::json!({"id": "b", "inheritsFrom": "a"}),
        )
        .await;

        let err = read_resolved_version_json(&root, "a").await.unwrap_err();
        let message = format!("{err:#}");
        assert!(message.contains("循环"), "{message}");
        assert!(message.contains("a -> b -> a"), "{message}");

        tokio::fs::remove_dir_all(&root).await.unwrap();
    }
}
