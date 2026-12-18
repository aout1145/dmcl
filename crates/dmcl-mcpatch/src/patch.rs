//! 加载器 patch：只描述「要改什么」的文档，以及应用它的规则。
//!
//! patch 里的字段（库、主类、启动参数、tweaker）本来就不属于 Mojang 的版本 JSON，
//! 所以单独建模；应用过的 patch 追加到 [`crate::PatchHistory::applied`]。

use anyhow::{Result, bail};
use dmcl_mcmeta::vanilla::{
    Argument, Arguments, Library, VersionJson, combine_libraries, version_is_higher,
};

use crate::deps::PatchRequirement;
use crate::history::PatchHistory;

/// 一份版本 patch。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionJsonPatch {
    /// 稳定标识：区分不同 patch，并与已有记录对应。
    pub id: String,
    /// 给人看的名称，不参与匹配。
    pub name: String,
    /// 必填。
    pub version: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub libraries: Vec<Library>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tweakers: Vec<String>,
    #[serde(default, rename = "mainClass", skip_serializing_if = "Option::is_none")]
    pub main_class: Option<String>,
    /// 这个 patch 对应的版本类型；只用于显示，不写回版本 JSON。
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 这个 patch 对应的发布时间；只用于显示，不写回版本 JSON。
    #[serde(
        default,
        rename = "releaseTime",
        skip_serializing_if = "Option::is_none"
    )]
    pub release_time: Option<String>,
    /// 要追加到目标版本参数末尾的启动参数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arguments: Option<Arguments>,
    /// 对 Minecraft、libraries 或其他补丁的依赖。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<PatchRequirement>,
    /// 与 Minecraft 版本、库版本或其他补丁的冲突。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<PatchRequirement>,
}

impl VersionJsonPatch {
    /// 校验依赖与冲突声明本身是否合法（不检查当前版本是否满足）。
    pub fn validate_requirements(&self) -> Result<()> {
        for requirement in self.requires.iter().chain(&self.conflicts) {
            if let Err(err) = requirement.validate() {
                bail!("补丁「{}」的依赖声明无效：{err:#}", self.id);
            }
        }
        Ok(())
    }
}

/// 对齐 patch 后的版本 JSON 与历史。
#[derive(Debug, Clone)]
pub struct PatchedVersion {
    /// 已经应用所有 patch 的版本文档，直接写进 `<name>.json`。
    pub version: VersionJson,
    /// 写进 `.dmcl/patches.json` 的安装历史。
    pub history: PatchHistory,
}

/// 基于原版快照顺序应用 patch，得到最终版本文档与对应的历史。
pub fn build_version(base: VersionJson, patches: &[VersionJsonPatch]) -> PatchedVersion {
    let mut version = base.clone();
    for patch in patches {
        apply_patch(&mut version, patch);
    }
    PatchedVersion {
        version,
        history: PatchHistory::new(base, patches.to_vec()),
    }
}

fn apply_patch(version: &mut VersionJson, patch: &VersionJsonPatch) {
    let current_libraries = std::mem::take(&mut version.libraries);
    version.libraries = apply_patch_libraries(&current_libraries, &patch.libraries);

    if let Some(main_class) = &patch.main_class {
        version.main_class = Some(main_class.clone());
    }

    if let Some(arguments) = &patch.arguments {
        append_patch_arguments(version, arguments);
    }

    for tweaker in &patch.tweakers {
        append_tweaker(version, tweaker);
    }
}

/// patch 的库合并规则：同键 + 同 rules 的库按版本号高者胜出，版本相同或无法比较时
/// 以 patch 为准（`version_is_higher` 的等值 / 无法比较都返回 `false`，由
/// [`combine_libraries`] 用 child 覆盖 parent），不同 rules 的变体共存。
fn apply_patch_libraries(current: &[Library], patch: &[Library]) -> Vec<Library> {
    combine_libraries(current, patch, |current, patch| {
        version_is_higher(&current.name, &patch.name)
    })
}

/// 把 patch 的 `arguments` 追加到目标版本的参数末尾。
///
/// 目标版本有 `arguments` 时按 `jvm` / `game` / `default-user-jvm` 分别追加；
/// 只有 `minecraftArguments`（1.12.2 及更早）时，把 patch 参数按字符串 token 接到末尾。
fn append_patch_arguments(json: &mut VersionJson, patch: &Arguments) {
    if let Some(arguments) = json.arguments.as_mut() {
        append_argument_list(&mut arguments.jvm, &patch.jvm);
        append_argument_list(&mut arguments.game, &patch.game);
        append_argument_list(&mut arguments.default_user_jvm, &patch.default_user_jvm);
        dmcl_mcmeta::json::merge_json_map(&mut arguments.extra, &patch.extra);
        return;
    }

    let mut tokens = Vec::new();
    for list in [&patch.game, &patch.jvm, &patch.default_user_jvm]
        .into_iter()
        .flatten()
    {
        push_plain_arguments(list, &mut tokens);
    }
    if tokens.is_empty() {
        return;
    }

    let arguments = json.minecraft_arguments.get_or_insert_with(String::new);
    if !arguments.is_empty() {
        arguments.push(' ');
    }
    arguments.push_str(&tokens.join(" "));
}

fn append_argument_list(target: &mut Option<Vec<Argument>>, source: &Option<Vec<Argument>>) {
    let Some(source) = source else {
        return;
    };
    match target {
        Some(target) => target.extend(source.iter().cloned()),
        None => *target = Some(source.clone()),
    }
}

fn push_plain_arguments(arguments: &[Argument], out: &mut Vec<String>) {
    for argument in arguments {
        match argument {
            Argument::Plain(value) => out.push(value.clone()),
            Argument::Ruled(ruled) => {
                if let Some(value) = &ruled.value {
                    value.push_into(out);
                }
            }
            Argument::Other(value) => {
                if let Some(value) = value.as_str() {
                    out.push(value.to_string());
                }
            }
        }
    }
}

const TWEAK_CLASS: &str = "--tweakClass";

fn append_tweaker(json: &mut VersionJson, tweaker: &str) {
    if let Some(arguments) = json.arguments.as_mut() {
        let game = arguments.game.get_or_insert_with(Vec::new);
        remove_plain_tweaker(game, tweaker);
        game.push(Argument::Plain(TWEAK_CLASS.to_string()));
        game.push(Argument::Plain(tweaker.to_string()));
        return;
    }

    let args = json.minecraft_arguments.get_or_insert_with(String::new);
    let mut tokens: Vec<String> = args.split_whitespace().map(str::to_owned).collect();
    let mut i = 0;
    while i + 1 < tokens.len() {
        if tokens[i] == TWEAK_CLASS && tokens[i + 1] == tweaker {
            tokens.drain(i..i + 2);
        } else {
            i += 1;
        }
    }
    tokens.push(TWEAK_CLASS.to_string());
    tokens.push(tweaker.to_string());
    *args = tokens.join(" ");
}

fn remove_plain_tweaker(game: &mut Vec<Argument>, tweaker: &str) {
    let mut i = 0;
    while i + 1 < game.len() {
        let is_flag = matches!(&game[i], Argument::Plain(value) if value == TWEAK_CLASS);
        let is_tweaker = matches!(&game[i + 1], Argument::Plain(value) if value == tweaker);
        if is_flag && is_tweaker {
            game.drain(i..i + 2);
        } else {
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::vanilla::VersionJson;

    struct Doc {
        base: VersionJson,
        version: VersionJson,
        patches: Vec<VersionJsonPatch>,
    }

    impl Doc {
        fn new(value: serde_json::Value) -> Self {
            let base: VersionJson = serde_json::from_value(value).unwrap();
            Self {
                version: base.clone(),
                base,
                patches: Vec::new(),
            }
        }

        fn apply(&mut self, patches: &[VersionJsonPatch]) {
            let mut all = self.patches.clone();
            all.extend(patches.iter().cloned());
            let built = crate::build_version(self.base.clone(), &all);
            self.version = built.version;
            self.patches = built.history.applied;
        }

        fn apply_patch(&mut self, patch: &VersionJsonPatch) {
            self.apply(std::slice::from_ref(patch));
        }
    }

    fn patch(value: serde_json::Value) -> VersionJsonPatch {
        serde_json::from_value(value).unwrap()
    }

    fn library_names(document: &Doc) -> Vec<&str> {
        document
            .version
            .libraries
            .iter()
            .map(|library| library.name.as_str())
            .collect()
    }

    fn plain_arguments(arguments: &Option<Vec<Argument>>) -> Vec<String> {
        arguments
            .as_ref()
            .unwrap()
            .iter()
            .filter_map(|argument| match argument {
                Argument::Plain(value) => Some(value.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_single_patch_updates_libraries_main_class_and_tweakers() {
        let mut doc = Doc::new(serde_json::json!({
            "mainClass": "A",
            "libraries": [{"name": "foo:bar:1"}],
            "arguments": {"game": ["--x"]}
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}],
            "mainClass": "B",
            "tweakers": ["optifine.OptiFineTweaker"]
        }));

        doc.apply_patch(&patch);

        assert_eq!(library_names(&doc), ["foo:bar:2"]);
        assert_eq!(doc.version.main_class.as_deref(), Some("B"));
        let game = plain_arguments(&doc.version.arguments.unwrap().game);
        assert_eq!(
            &game[game.len() - 2..],
            ["--tweakClass", "optifine.OptiFineTweaker"]
        );
        assert_eq!(doc.patches.len(), 1);
        assert_eq!(doc.patches[0].id, "p");
        assert_eq!(doc.base.main_class.as_deref(), Some("A"));
    }

    #[test]
    fn patch_arguments_are_appended_after_the_existing_arguments() {
        let mut doc = Doc::new(serde_json::json!({
            "arguments": {
                "jvm": ["-Xa"],
                "game": ["--one"]
            }
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "arguments": {
                "jvm": ["-Xb"],
                "game": ["--two"],
                "default-user-jvm": ["-Dd"]
            }
        }));

        doc.apply_patch(&patch);

        let arguments = doc.version.arguments.as_ref().unwrap();
        assert_eq!(plain_arguments(&arguments.jvm), ["-Xa", "-Xb"]);
        assert_eq!(plain_arguments(&arguments.game), ["--one", "--two"]);
        assert_eq!(plain_arguments(&arguments.default_user_jvm), ["-Dd"]);
    }

    #[test]
    fn patch_arguments_are_appended_to_legacy_minecraft_arguments() {
        let mut doc = Doc::new(serde_json::json!({
            "minecraftArguments": "--username x"
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "arguments": {"game": ["--two", "--three"]}
        }));

        doc.apply_patch(&patch);

        assert_eq!(
            doc.version.minecraft_arguments.as_deref(),
            Some("--username x --two --three")
        );
    }

    #[test]
    fn patch_type_and_release_time_are_display_only() {
        let mut doc = Doc::new(serde_json::json!({
            "type": "release",
            "releaseTime": "2023-01-01T00:00:00+00:00"
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "type": "snapshot",
            "releaseTime": "2024-02-02T00:00:00+00:00"
        }));

        doc.apply_patch(&patch);

        assert_eq!(doc.version.kind.as_deref(), Some("release"));
        assert_eq!(
            doc.version.release_time.as_deref(),
            Some("2023-01-01T00:00:00+00:00")
        );
        assert_eq!(doc.patches[0].kind.as_deref(), Some("snapshot"));
        assert_eq!(
            doc.patches[0].release_time.as_deref(),
            Some("2024-02-02T00:00:00+00:00")
        );
    }

    #[test]
    fn legacy_minecraft_arguments_get_the_tweaker_appended() {
        let mut doc = Doc::new(serde_json::json!({
            "minecraftArguments": "--username x"
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "tweakers": ["optifine.OptiFineTweaker"]
        }));

        doc.apply_patch(&patch);

        assert_eq!(
            doc.version.minecraft_arguments.as_deref(),
            Some("--username x --tweakClass optifine.OptiFineTweaker")
        );
    }

    #[test]
    fn an_existing_tweaker_is_removed_and_appended_at_the_end() {
        let mut doc = Doc::new(serde_json::json!({
            "arguments": {"game": ["--tweakClass", "A", "--x"]}
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "tweakers": ["A"]
        }));

        doc.apply_patch(&patch);

        let game = plain_arguments(&doc.version.arguments.unwrap().game);
        assert_eq!(game, ["--x", "--tweakClass", "A"]);
    }

    #[test]
    fn later_patches_keep_the_higher_version() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [{"name": "foo:bar:1"}],
            "arguments": {"game": []}
        }));
        let first = patch(serde_json::json!({
            "id": "one",
            "name": "one",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}],
            "mainClass": "B",
            "tweakers": ["A"]
        }));
        let second = patch(serde_json::json!({
            "id": "two",
            "name": "two",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}],
            "mainClass": "C",
            "tweakers": ["B"]
        }));

        doc.apply(&[first, second]);

        assert_eq!(library_names(&doc), ["foo:bar:2"]);
        assert_eq!(doc.version.main_class.as_deref(), Some("C"));
        let game = plain_arguments(&doc.version.arguments.unwrap().game);
        assert_eq!(
            &game[game.len() - 4..],
            ["--tweakClass", "A", "--tweakClass", "B"]
        );
        assert_eq!(doc.patches.len(), 2);
    }

    #[test]
    fn a_patch_still_loses_to_a_higher_version_from_the_original() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [{"name": "foo:bar:9"}]
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        doc.apply_patch(&patch);

        assert_eq!(library_names(&doc), ["foo:bar:9"]);
    }

    #[test]
    fn a_patch_overrides_the_same_version() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [{
                "name": "foo:bar:1",
                "downloads": {"artifact": {"path": "official.jar"}}
            }]
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "downloads": {"artifact": {"path": "dmcl.jar"}}
            }]
        }));

        doc.apply_patch(&patch);

        assert_eq!(library_names(&doc), ["foo:bar:1"]);
        let artifact = doc.version.libraries[0]
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.artifact.as_ref())
            .unwrap();
        assert_eq!(artifact.path.as_deref(), Some("dmcl.jar"));
    }

    #[test]
    fn a_same_version_patch_keeps_the_classifiers_it_does_not_set() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [{
                "name": "org.lwjgl:lwjgl-platform:2.9.4",
                "natives": {"linux": "natives-linux", "windows": "natives-windows"},
                "downloads": {"classifiers": {
                    "natives-linux": {
                        "url": "https://example.com/natives-linux.jar",
                        "path": "org/lwjgl/lwjgl-platform/2.9.4/lwjgl-platform-2.9.4-natives-linux.jar"
                    },
                    "natives-windows": {
                        "url": "https://example.com/natives-windows.jar",
                        "path": "org/lwjgl/lwjgl-platform/2.9.4/lwjgl-platform-2.9.4-natives-windows.jar"
                    }
                }}
            }]
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "libraries": [{
                "name": "org.lwjgl:lwjgl-platform:2.9.4",
                "natives": {"linux": "natives-linux"},
                "downloads": {"classifiers": {
                    "natives-linux": {"path": "dmcl/lwjgl-platform-2.9.4-natives-linux.jar"}
                }}
            }]
        }));

        doc.apply_patch(&patch);

        assert_eq!(library_names(&doc), ["org.lwjgl:lwjgl-platform:2.9.4"]);
        let library = &doc.version.libraries[0];
        assert_eq!(
            library
                .natives
                .as_ref()
                .unwrap()
                .get("windows")
                .map(String::as_str),
            Some("natives-windows")
        );
        let classifiers = library
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.classifiers.as_ref())
            .unwrap();
        assert_eq!(classifiers.len(), 2);
        assert_eq!(
            classifiers["natives-linux"].path.as_deref(),
            Some("dmcl/lwjgl-platform-2.9.4-natives-linux.jar")
        );
        assert_eq!(classifiers["natives-linux"].url, None);
        assert_eq!(
            classifiers["natives-windows"].url.as_deref(),
            Some("https://example.com/natives-windows.jar")
        );
    }

    #[test]
    fn applying_again_keeps_higher_versions_from_earlier_patches() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [{"name": "foo:bar:1"}]
        }));
        let first = patch(serde_json::json!({
            "id": "one",
            "name": "one",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}]
        }));
        let second = patch(serde_json::json!({
            "id": "two",
            "name": "two",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        doc.apply_patch(&first);
        doc.apply_patch(&second);

        assert_eq!(library_names(&doc), ["foo:bar:2"]);
        assert_eq!(doc.patches.len(), 2);
        let history: Vec<&str> = doc
            .patches
            .iter()
            .map(|patch| patch.name.as_str())
            .collect();
        assert_eq!(history, ["one", "two"]);
    }

    #[test]
    fn different_rules_keep_both_variants_across_patches() {
        let mut doc = Doc::new(serde_json::json!({}));
        let first = patch(serde_json::json!({
            "id": "one",
            "name": "one",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "rules": [{"action": "allow", "os": {"name": "linux"}}]
            }]
        }));
        let second = patch(serde_json::json!({
            "id": "two",
            "name": "two",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "rules": [{"action": "allow", "os": {"name": "windows"}}]
            }]
        }));

        doc.apply(&[first, second]);

        assert_eq!(doc.version.libraries.len(), 2);
        assert_eq!(
            doc.version.libraries[0].rules.as_ref().unwrap()[0]
                .os
                .as_ref()
                .unwrap()
                .name
                .as_deref(),
            Some("windows")
        );
        assert_eq!(
            doc.version.libraries[1].rules.as_ref().unwrap()[0]
                .os
                .as_ref()
                .unwrap()
                .name
                .as_deref(),
            Some("linux")
        );
    }

    #[test]
    fn applying_a_patch_keeps_complementary_duplicate_libraries() {
        let mut doc = Doc::new(serde_json::json!({
            "libraries": [
                {
                    "name": "org.lwjgl:lwjgl:3.2.2",
                    "downloads": {"artifact": {"path": "lwjgl.jar"}}
                },
                {
                    "name": "org.lwjgl:lwjgl:3.2.2",
                    "downloads": {
                        "artifact": {"path": "lwjgl.jar"},
                        "classifiers": {"natives-linux": {"path": "lwjgl-natives.jar"}}
                    },
                    "natives": {"linux": "natives-linux"}
                }
            ]
        }));
        let patch = patch(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        doc.apply_patch(&patch);

        assert_eq!(library_names(&doc), ["foo:bar:1", "org.lwjgl:lwjgl:3.2.2"]);
        assert!(doc.version.libraries[1].natives.is_some());
    }

    #[test]
    fn an_empty_patch_list_still_records_the_base_snapshot() {
        let built = crate::build_version(
            serde_json::from_value(serde_json::json!({
                "mainClass": "A",
                "libraries": [{"name": "foo:bar:1"}]
            }))
            .unwrap(),
            &[],
        );

        assert_eq!(built.history.format, crate::HISTORY_FORMAT);
        assert_eq!(built.history.base.main_class.as_deref(), Some("A"));
        assert!(built.history.applied.is_empty());
        assert_eq!(built.version.main_class.as_deref(), Some("A"));
    }

    #[test]
    fn patches_reject_unknown_fields() {
        let err = serde_json::from_value::<VersionJsonPatch>(serde_json::json!({
            "id": "p",
            "name": "p",
            "version": "1",
            "min_java_version": 21
        }))
        .unwrap_err();
        assert!(err.to_string().contains("unknown field"), "{err}");
    }

    #[test]
    fn a_foreign_patches_field_stays_in_extra() {
        let document: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.12.2-forge",
            "patches": [{"id": "resolved.1.12.2-forge"}]
        }))
        .unwrap();

        assert_eq!(document.extra["patches"][0]["id"], "resolved.1.12.2-forge");
    }
}
