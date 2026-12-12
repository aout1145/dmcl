//! `versions/<name>/<name>.json` 的 Dacite 文档：原版版本 JSON + patch 历史。
//!
//! 继承链的合并仍走 [`dmcl_mcmeta::vanilla::VersionJson::merge`]；这里只补上
//! `dmcl-patches` 的语义：不合并历史，子文档有什么就用什么。

use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use dmcl_mcmeta::layout::version_json_path;
use dmcl_mcmeta::vanilla::VersionJson as VanillaJson;
use dmcl_mirror::UrlFields;
use serde_json::Value;

use crate::patch::VersionJsonPatch;

/// 一份落盘的版本 JSON。
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct VersionJson {
    /// 原版字段。
    #[serde(flatten)]
    pub version: VanillaJson,
    /// 这个版本已经应用过的 patch（JSON 键为 `dmcl-patches`）。
    ///
    /// `patches[0]` 是未修改的原版 JSON，其后按应用顺序存放 [`VersionJsonPatch`] 的 JSON。
    /// 不使用 `patches` 这个键，避免和 HMCL 写在版本 JSON 里的同名字段冲突。
    #[serde(
        default,
        rename = "dmcl-patches",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub patches: Vec<Value>,
}

impl VersionJson {
    /// 把 `child` 合并进 `self`（`self` 是父版本）。
    ///
    /// 原版字段按 [`VanillaJson::merge`] 合并；`dmcl-patches` 不合并历史，直接采用子
    /// 文档的值（子文档没有就清空）。
    pub fn merge(&mut self, child: &VersionJson) {
        self.version.merge(&child.version);
        self.patches = child.patches.clone();
    }

    /// 应用前的原版快照（`patches[0]`）。
    pub fn base(&self) -> Result<VanillaJson> {
        let value = self
            .patches
            .first()
            .ok_or_else(|| anyhow::anyhow!("版本没有 dmcl-patches 历史"))?;
        serde_json::from_value(value.clone()).context("无法解析 dmcl-patches[0]")
    }

    /// 已经应用过的 patch（跳过原版快照）。
    pub fn applied_patches(&self) -> Result<Vec<VersionJsonPatch>> {
        self.patches
            .iter()
            .skip(1)
            .map(|value| {
                serde_json::from_value(value.clone()).context("无法解析已应用的加载器 patch")
            })
            .collect()
    }
}

impl UrlFields for VersionJson {
    fn for_each_url_mut(&mut self, f: &mut dyn FnMut(&mut String)) {
        self.version.for_each_url_mut(f);
        for patch in &mut self.patches {
            if let Ok(mut entry) = serde_json::from_value::<VanillaJson>(patch.clone()) {
                entry.for_each_url_mut(f);
                if let Ok(value) = serde_json::to_value(entry) {
                    *patch = value;
                }
            }
        }
    }
}

/// 读一个版本 JSON 文件。
pub async fn read_version_json(path: &Path) -> Result<VersionJson> {
    let text = tokio::fs::read_to_string(path)
        .await
        .with_context(|| format!("无法读取 {}", path.display()))?;
    let document: VersionJson =
        serde_json::from_str(&text).with_context(|| format!("无法解析 {}", path.display()))?;
    // 磁盘上的文档保留原样；下载时 `Source::candidates` 会按官方 base 展开镜像。
    Ok(document)
}

/// 读取版本 JSON，并沿 `inheritsFrom` 递归解析整条继承链。
///
/// 最终文档从根祖先开始，依次 merge 到叶子版本。完全解析后清空 `inheritsFrom`；
/// 如果合并结果没有 `jar`，把它设成根祖先（叶子没有父版本时保持 `None`）。
pub async fn read_resolved_version_json(
    root_path: &Path,
    version_name: &str,
) -> Result<VersionJson> {
    // 叶子 -> ... -> 根祖先
    let mut chain: Vec<(String, VersionJson)> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut current = version_name.to_string();

    loop {
        if !visited.insert(current.clone()) {
            let mut names: Vec<&str> = chain.iter().map(|(name, _)| name.as_str()).collect();
            names.push(&current);
            anyhow::bail!("版本继承出现循环：{}", names.join(" -> "));
        }

        let document = read_version_json(&version_json_path(root_path, &current)).await?;
        let parent = document.version.inherits_from.clone();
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
    if resolved.version.jar.as_deref().is_some_and(str::is_empty) {
        resolved.version.jar = None;
    }
    if resolved.version.jar.is_none() && root_name != version_name {
        resolved.version.jar = Some(root_name);
    }
    resolved.version.inherits_from = None;

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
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
        // 叶子和中间版本没有的字段从根祖先保留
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
    async fn patch_history_follows_the_leaf_document() {
        let root = work_dir("patches");
        write_version(
            &root,
            "parent",
            serde_json::json!({"id": "parent", "dmcl-patches": [{"id": "ignored"}]}),
        )
        .await;
        write_version(
            &root,
            "child",
            serde_json::json!({
                "id": "child",
                "inheritsFrom": "parent",
                "dmcl-patches": [{"id": "child"}, {"name": "forge", "version": "47.2.0"}]
            }),
        )
        .await;

        let resolved = read_resolved_version_json(&root, "child").await.unwrap();

        assert_eq!(resolved.patches.len(), 2);
        assert_eq!(resolved.patches[0]["id"], "child");
        let applied = resolved.applied_patches().unwrap();
        assert_eq!(applied[0].name, "forge");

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
