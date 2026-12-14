//! 加载器 patch：只描述「要改什么」的文档，以及应用它的规则。
//!
//! patch 里的字段（库、主类、启动参数、tweaker）本来就不属于 Mojang 的版本 JSON，
//! 所以单独建模；应用过的 patch 追加到 [`crate::version_json::VersionJson::patches`]。

use anyhow::Result;
use dmcl_mcmeta::json::JsonMap;
use dmcl_mcmeta::vanilla::{
    combine_libraries, version_is_higher, Argument, Arguments, Library, VersionJson,
};
use serde_json::Value;

/// 一份版本 patch。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct VersionJsonPatch {
    /// 必填。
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
    /// 未知字段原样保留（例如 `priority`、`min_java_version`）。
    #[serde(flatten)]
    pub extra: JsonMap,
}

impl crate::version_json::VersionJson {
    /// 应用单个 patch。
    pub fn apply_patch(&mut self, patch: &VersionJsonPatch) -> Result<()> {
        self.apply_patches(std::slice::from_ref(patch))
    }

    /// 按顺序应用多个 patch。
    ///
    /// 第一次调用（`dmcl-patches` 为空）会先把当前文档记录为原版快照；即使传入空列表，
    /// 也会留下这条历史，因此原版安装同样会得到 `dmcl-patches[0]`。
    pub fn apply_patches(&mut self, patches: &[VersionJsonPatch]) -> Result<()> {
        // 先序列化新 patch，保证失败时不做任何修改。
        let encoded_patches: Vec<Value> = patches
            .iter()
            .map(serde_json::to_value)
            .collect::<Result<_, _>>()?;

        let original = if self.patches.is_empty() {
            Some(serde_json::to_value(&self.version)?)
        } else {
            None
        };

        if let Some(original) = original {
            self.patches.push(original);
        }

        for (patch, encoded) in patches.iter().zip(encoded_patches) {
            apply_patch(&mut self.version, patch);
            self.patches.push(encoded);
        }

        Ok(())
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

    fn document(value: serde_json::Value) -> crate::version_json::VersionJson {
        serde_json::from_value(value).unwrap()
    }

    fn patch(value: serde_json::Value) -> VersionJsonPatch {
        serde_json::from_value(value).unwrap()
    }

    fn library_names(document: &crate::version_json::VersionJson) -> Vec<&str> {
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
        let mut document = document(serde_json::json!({
            "mainClass": "A",
            "libraries": [{"name": "foo:bar:1"}],
            "arguments": {"game": ["--x"]}
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}],
            "mainClass": "B",
            "tweakers": ["optifine.OptiFineTweaker"]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(library_names(&document), ["foo:bar:2"]);
        assert_eq!(document.version.main_class.as_deref(), Some("B"));
        let game = plain_arguments(&document.version.arguments.unwrap().game);
        assert_eq!(
            &game[game.len() - 2..],
            ["--tweakClass", "optifine.OptiFineTweaker"]
        );
        assert_eq!(document.patches.len(), 2);
        assert_eq!(document.patches[0]["mainClass"], "A");
        assert!(document.patches[0].get("dmcl-patches").is_none());
        assert_eq!(document.patches[1], serde_json::to_value(&patch).unwrap());
    }

    #[test]
    fn patch_arguments_are_appended_after_the_existing_arguments() {
        let mut document = document(serde_json::json!({
            "arguments": {
                "jvm": ["-Xa"],
                "game": ["--one"]
            }
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "arguments": {
                "jvm": ["-Xb"],
                "game": ["--two"],
                "default-user-jvm": ["-Dd"]
            }
        }));

        document.apply_patch(&patch).unwrap();

        let arguments = document.version.arguments.as_ref().unwrap();
        assert_eq!(plain_arguments(&arguments.jvm), ["-Xa", "-Xb"]);
        assert_eq!(plain_arguments(&arguments.game), ["--one", "--two"]);
        assert_eq!(plain_arguments(&arguments.default_user_jvm), ["-Dd"]);
    }

    #[test]
    fn patch_arguments_are_appended_to_legacy_minecraft_arguments() {
        let mut document = document(serde_json::json!({
            "minecraftArguments": "--username x"
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "arguments": {"game": ["--two", "--three"]}
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(
            document.version.minecraft_arguments.as_deref(),
            Some("--username x --two --three")
        );
    }

    #[test]
    fn patch_type_and_release_time_are_display_only() {
        let mut document = document(serde_json::json!({
            "type": "release",
            "releaseTime": "2023-01-01T00:00:00+00:00"
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "type": "snapshot",
            "releaseTime": "2024-02-02T00:00:00+00:00"
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(document.version.kind.as_deref(), Some("release"));
        assert_eq!(
            document.version.release_time.as_deref(),
            Some("2023-01-01T00:00:00+00:00")
        );
        assert_eq!(document.patches[1]["type"], "snapshot");
        assert_eq!(
            document.patches[1]["releaseTime"],
            "2024-02-02T00:00:00+00:00"
        );
    }

    #[test]
    fn legacy_minecraft_arguments_get_the_tweaker_appended() {
        let mut document = document(serde_json::json!({
            "minecraftArguments": "--username x"
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "tweakers": ["optifine.OptiFineTweaker"]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(
            document.version.minecraft_arguments.as_deref(),
            Some("--username x --tweakClass optifine.OptiFineTweaker")
        );
    }

    #[test]
    fn an_existing_tweaker_is_removed_and_appended_at_the_end() {
        let mut document = document(serde_json::json!({
            "arguments": {"game": ["--tweakClass", "A", "--x"]}
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "tweakers": ["A"]
        }));

        document.apply_patch(&patch).unwrap();

        let game = plain_arguments(&document.version.arguments.unwrap().game);
        assert_eq!(game, ["--x", "--tweakClass", "A"]);
    }

    #[test]
    fn later_patches_keep_the_higher_version() {
        let mut document = document(serde_json::json!({
            "libraries": [{"name": "foo:bar:1"}],
            "arguments": {"game": []}
        }));
        let first = patch(serde_json::json!({
            "name": "one",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}],
            "mainClass": "B",
            "tweakers": ["A"]
        }));
        let second = patch(serde_json::json!({
            "name": "two",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}],
            "mainClass": "C",
            "tweakers": ["B"]
        }));

        document.apply_patches(&[first, second]).unwrap();

        assert_eq!(library_names(&document), ["foo:bar:2"]);
        assert_eq!(document.version.main_class.as_deref(), Some("C"));
        let game = plain_arguments(&document.version.arguments.unwrap().game);
        assert_eq!(
            &game[game.len() - 4..],
            ["--tweakClass", "A", "--tweakClass", "B"]
        );
        assert_eq!(document.patches.len(), 3);
    }

    #[test]
    fn a_patch_still_loses_to_a_higher_version_from_the_original() {
        let mut document = document(serde_json::json!({
            "libraries": [{"name": "foo:bar:9"}]
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(library_names(&document), ["foo:bar:9"]);
    }

    #[test]
    fn a_patch_overrides_the_same_version() {
        let mut document = document(serde_json::json!({
            "libraries": [{
                "name": "foo:bar:1",
                "downloads": {"artifact": {"path": "official.jar"}}
            }]
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "downloads": {"artifact": {"path": "dmcl.jar"}}
            }]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(library_names(&document), ["foo:bar:1"]);
        let artifact = document.version.libraries[0]
            .downloads
            .as_ref()
            .and_then(|downloads| downloads.artifact.as_ref())
            .unwrap();
        assert_eq!(artifact.path.as_deref(), Some("dmcl.jar"));
    }

    #[test]
    fn a_same_version_patch_keeps_the_classifiers_it_does_not_set() {
        let mut document = document(serde_json::json!({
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
            "name": "lwjgl2-ime",
            "version": "1",
            "libraries": [{
                "name": "org.lwjgl:lwjgl-platform:2.9.4",
                "natives": {"linux": "natives-linux"},
                "downloads": {"classifiers": {
                    "natives-linux": {"path": "dmcl/lwjgl-platform-2.9.4-natives-linux.jar"}
                }}
            }]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(library_names(&document), ["org.lwjgl:lwjgl-platform:2.9.4"]);
        let library = &document.version.libraries[0];
        // 平台到分类器的映射也要补齐，否则 Windows 上找不到自己的 natives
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
        // 补丁自己的分类器优先，没写的分类器（其它平台）从上游保留。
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
    fn a_later_apply_call_keeps_the_higher_version_from_an_earlier_patch() {
        let mut document = document(serde_json::json!({
            "libraries": [{"name": "foo:bar:1"}]
        }));
        let first = patch(serde_json::json!({
            "name": "one",
            "version": "1",
            "libraries": [{"name": "foo:bar:2"}]
        }));
        let second = patch(serde_json::json!({
            "name": "two",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        document.apply_patch(&first).unwrap();
        document.apply_patch(&second).unwrap();

        assert_eq!(library_names(&document), ["foo:bar:2"]);
        assert_eq!(document.patches.len(), 3);

        let history: Vec<&str> = document.patches[1..]
            .iter()
            .map(|value| value["name"].as_str().unwrap())
            .collect();
        assert_eq!(history, ["one", "two"]);
    }

    #[test]
    fn different_rules_keep_both_variants_across_patches() {
        let mut document = document(serde_json::json!({}));
        let first = patch(serde_json::json!({
            "name": "one",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "rules": [{"action": "allow", "os": {"name": "linux"}}]
            }]
        }));
        let second = patch(serde_json::json!({
            "name": "two",
            "version": "1",
            "libraries": [{
                "name": "foo:bar:1",
                "rules": [{"action": "allow", "os": {"name": "windows"}}]
            }]
        }));

        document.apply_patches(&[first, second]).unwrap();

        assert_eq!(document.version.libraries.len(), 2);
        assert_eq!(
            document.version.libraries[0].rules.as_ref().unwrap()[0]
                .os
                .as_ref()
                .unwrap()
                .name
                .as_deref(),
            Some("windows")
        );
        assert_eq!(
            document.version.libraries[1].rules.as_ref().unwrap()[0]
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
        let mut document = document(serde_json::json!({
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
            "name": "p",
            "version": "1",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        document.apply_patch(&patch).unwrap();

        assert_eq!(
            library_names(&document),
            ["foo:bar:1", "org.lwjgl:lwjgl:3.2.2"]
        );
        assert!(document.version.libraries[1].natives.is_some());
    }

    #[test]
    fn an_empty_patch_list_records_the_original_snapshot() {
        let mut document = document(serde_json::json!({
            "mainClass": "A",
            "libraries": [{"name": "foo:bar:1"}]
        }));

        document.apply_patches(&[]).unwrap();

        assert_eq!(document.patches.len(), 1);
        assert_eq!(document.patches[0]["mainClass"], "A");
        assert!(document.patches[0].get("dmcl-patches").is_none());

        // 已经有历史时再次应用空列表不会重复记录。
        document.apply_patches(&[]).unwrap();
        assert_eq!(document.patches.len(), 1);
    }

    #[test]
    fn patch_history_urls_are_resolved_to_official() {
        let mut document = document(serde_json::json!({
            "libraries": [{
                "name": "foo:bar:1",
                "downloads": {"artifact": {
                    "url": "https://bmclapi2.bangbang93.com/maven/foo/bar/1/bar-1.jar"
                }}
            }]
        }));
        let patch = patch(serde_json::json!({
            "name": "p",
            "version": "1",
            "libraries": [{
                "name": "foo:baz:1",
                "downloads": {"artifact": {
                    "url": "https://bmclapi2.bangbang93.com/maven/foo/baz/1/baz-1.jar"
                }}
            }]
        }));
        document.apply_patch(&patch).unwrap();

        let mirrors = dmcl_mcmeta::source::mirror_set();
        mirrors.resolve_official_urls(&mut document);
        assert_eq!(
            document.patches[0]["libraries"][0]["downloads"]["artifact"]["url"],
            "https://libraries.minecraft.net/foo/bar/1/bar-1.jar"
        );
        assert_eq!(
            document.patches[1]["libraries"][0]["downloads"]["artifact"]["url"],
            "https://libraries.minecraft.net/foo/baz/1/baz-1.jar"
        );
    }

    #[test]
    fn patch_history_is_stored_under_the_dmcl_key() {
        let mut document = document(serde_json::json!({"id": "1.20.1"}));

        document.apply_patches(&[]).unwrap();

        let value = serde_json::to_value(&document).unwrap();
        assert!(value.get("patches").is_none());
        assert_eq!(value["dmcl-patches"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn a_foreign_patches_field_stays_in_extra() {
        let document = document(serde_json::json!({
            "id": "1.12.2-forge",
            "patches": [{"id": "resolved.1.12.2-forge"}]
        }));

        assert!(document.patches.is_empty());
        assert_eq!(
            document.version.extra["patches"][0]["id"],
            "resolved.1.12.2-forge"
        );
    }
}
