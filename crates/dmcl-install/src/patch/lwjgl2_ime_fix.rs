//! LWJGL 2.9.x 的中文输入补丁（LWJGL2 IME Fix），内置补丁之一。
//!
//! 它不是加载器：不改主类、不改启动参数，只把版本里的 LWJGL 换成改写过的副本。
//! 补丁由上游统一的 installer jar 生成，启动器不重写里面的逻辑：
//!
//! * 读取 installer 内的 `install_profile.json`，按目标版本的 LWJGL 版本找到输入清单；
//! * 把清单列出的官方库下载到 `libraries/`；
//! * 用 Java 运行 installer 生成补丁后的类 jar、`lwjgl-platform` 主 jar（如有）与
//!   Linux/Windows natives jar；
//! * 把 `versions/<LWJGL 版本>/version.json` 模板里的库列表作为 patch 应用到原版 JSON。
//!
//! 版本串在版本段后追加 `-<补丁版本>-ime-fix`，`-ime-fix` 放最末，合并时按版本取高者
//! 才会选中补丁条目。产物没有下载地址，启动时只做本地校验。
//!
//! installer jar 由 [`dmcl_lwjgl2_ime_fix`] 在构建时按 crate 版本对应的 release tag
//! 取回并整体嵌入；这里只解析清单、准备库并运行它。

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock};

use anyhow::{anyhow, bail, Context, Result};
use dmcl_download::{Checksum, DownloadContext};
use dmcl_game::{base_name, download_planned, PlannedFile, ResolvedVersion};
use dmcl_mcmeta::layout::libraries_dir;
use dmcl_mcmeta::maven::{lib_name_get_version, lib_name_to_path};
use dmcl_mcmeta::os::Os;
use dmcl_mcmeta::vanilla::{rules_allow, Artifact, Library, RuleContext, VersionJson};
use dmcl_mcpatch::{PatchRequirement, VersionConstraint, VersionJsonPatch};
use dmcl_task::{task_fn, CommandTask, Task, TaskContext};
use serde::Deserialize;

use crate::archive::read_entry;
use crate::options::InstallOptions;
use crate::patch::{BuiltinPatch, BuiltinPatchContext, BuiltinPatchTask};

/// patch 条目的版本，与补丁 release 的 tag 对齐。
///
/// 补丁内容变化时递增：内置补丁据此判断要不要重新生成产物。
pub use dmcl_lwjgl2_ime_fix::VERSION as PATCH_VERSION;

/// 内置补丁定义（内置补丁表与安装 / 更新流程共用）。
///
/// 补丁依赖由统一元数据描述：发布时间覆盖 1.1（2012-01-11）到 1.12.2（2017-09-18），
/// 原版 libraries 里的 LWJGL 必须是 installer 支持的五条版本线之一。
pub(crate) const BUILTIN_PATCH: BuiltinPatch = BuiltinPatch {
    id: "lwjgl2-ime-fix",
    name: "LWJGL2 IME Fix",
    description: "修复 LWJGL 2.9.x 的输入法输入。",
    version: PATCH_VERSION,
    default_enabled: true,
    requires: requirements,
    conflicts,
    concrete_requires: Some(concrete_requirements),
    task: lwjgl2_ime_fix_task,
};

/// 适用性要求：发布时间覆盖 1.1 到 1.12.2，原版 LWJGL 是支持的五条版本线之一。
fn requirements() -> Vec<PatchRequirement> {
    vec![
        PatchRequirement::minecraft_release(Some("2012-01-11"), Some("2017-09-18")),
        PatchRequirement::library(
            CLASS_LIBRARY,
            Some(VersionConstraint::one_of([
                "2.9.0",
                "2.9.1-nightly-20131120",
                "2.9.1",
                "2.9.3",
                "2.9.4-nightly-20150209",
            ])),
        ),
    ]
}

fn conflicts() -> Vec<PatchRequirement> {
    Vec::new()
}

/// 类 jar 的坐标前缀。
const CLASS_LIBRARY: &str = "org.lwjgl.lwjgl:lwjgl";

/// 生成 patch 时写入具体依赖：实际命中的 LWJGL 版本和原版 Minecraft 版本。
fn concrete_requirements(base: &VersionJson) -> Option<Vec<PatchRequirement>> {
    let lwjgl = supported_version(&base.libraries)?;
    let mut requirements = Vec::new();
    if let Some(id) = base.id.as_deref().filter(|id| !id.is_empty()) {
        requirements.push(PatchRequirement::minecraft_equals(id));
    }
    requirements.push(PatchRequirement::library(
        CLASS_LIBRARY,
        Some(VersionConstraint::exact(lwjgl)),
    ));
    Some(requirements)
}

#[derive(Debug, Deserialize)]
struct InstallProfile {
    #[serde(default)]
    profile: String,
    version: String,
    targets: BTreeMap<String, InstallTarget>,
}

#[derive(Debug, Clone, Deserialize)]
struct InstallTarget {
    #[serde(rename = "versionJson")]
    version_json: String,
    libraries: Vec<Library>,
}

#[derive(Debug, Deserialize)]
struct VersionTemplate {
    libraries: Vec<Library>,
}

/// 一条 LWJGL 版本线的输入清单与生成结果模板。
#[derive(Debug, Clone)]
struct TargetData {
    inputs: Vec<Library>,
    outputs: Vec<Library>,
}

/// 从 installer jar 解析出的清单与模板。
#[derive(Debug)]
struct InstallerData {
    targets: BTreeMap<String, TargetData>,
}

static INSTALLER: LazyLock<Result<InstallerData, String>> = LazyLock::new(|| {
    parse_installer(dmcl_lwjgl2_ime_fix::installer_jar()).map_err(|err| format!("{err:#}"))
});

fn installer_data() -> Result<&'static InstallerData> {
    INSTALLER.as_ref().map_err(|err| anyhow!("{err}"))
}

fn parse_installer(bytes: &[u8]) -> Result<InstallerData> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context("无法打开安装器 jar")?;
    let profile: InstallProfile = serde_json::from_slice(
        &read_entry(&mut archive, "install_profile.json")
            .context("安装器缺少 install_profile.json")?,
    )
    .context("无法解析 install_profile.json")?;
    if profile.profile != "lwjgl2-ime-fix" {
        bail!("安装器 profile 不符：{}", profile.profile);
    }
    if profile.version != PATCH_VERSION {
        bail!(
            "安装器版本 {} 与启动器内置的 {} 不符",
            profile.version,
            PATCH_VERSION
        );
    }

    let mut targets = BTreeMap::new();
    for (lwjgl, target) in profile.targets {
        let path = target.version_json.trim_start_matches('/');
        let template: VersionTemplate = serde_json::from_slice(
            &read_entry(&mut archive, path).with_context(|| format!("安装器缺少 {path}"))?,
        )
        .with_context(|| format!("无法解析 {path}"))?;
        targets.insert(
            lwjgl,
            TargetData {
                inputs: target.libraries,
                outputs: template.libraries,
            },
        );
    }
    Ok(InstallerData { targets })
}

/// 目标版本的补丁解析结果。
#[derive(Debug, Clone)]
struct Target {
    /// 传给安装器的 LWJGL 版本线。
    lwjgl: String,
    /// 运行安装器需要的 Java 大版本。
    java_major: u32,
    /// 需要下载的官方库。
    inputs: Vec<Library>,
    /// 模板里的补丁库。
    outputs: Vec<Library>,
}

/// 目标版本里的 LWJGL 是否属于受支持的版本线。
///
/// 只看非 macOS 的条目：1.8 起 macOS 另用 `2.9.2-nightly-*`，本补丁不处理它。
pub fn is_supported(libraries: &[Library]) -> bool {
    supported_version(libraries).is_some()
}

fn supported_version(libraries: &[Library]) -> Option<String> {
    let version = official_lwjgl_version(libraries).ok()?;
    installer_data()
        .ok()?
        .targets
        .contains_key(&version)
        .then_some(version)
}

/// 从原版版本 JSON 里取非 macOS 的 LWJGL 版本。
fn official_lwjgl_version(libraries: &[Library]) -> Result<String> {
    let ctx = non_macos_context();
    let class = libraries
        .iter()
        .find(|library| {
            has_coordinate(&library.name, CLASS_LIBRARY) && rules_allow(&library.rules, &ctx)
        })
        .ok_or_else(|| anyhow!("目标版本没有 org.lwjgl.lwjgl:lwjgl（1.13 起改用 LWJGL 3）"))?;
    Ok(lib_name_get_version(&class.name))
}

/// 用来挑「非 macOS」库条目的规则上下文。
fn non_macos_context() -> RuleContext {
    RuleContext {
        os_name: Os::Linux.mc_name(),
        arch: "x86_64",
        os_version: None,
        features: BTreeMap::new(),
    }
}

fn has_coordinate(name: &str, coordinate: &str) -> bool {
    name == coordinate
        || name
            .strip_prefix(coordinate)
            .is_some_and(|rest| rest.starts_with(':'))
}

/// 按原版版本 JSON 的 LWJGL 版本找到 installer 里的输入清单与输出模板。
fn resolve_target(version: &ResolvedVersion) -> Result<Target> {
    let lwjgl = official_lwjgl_version(&version.json.libraries)?;
    let data = installer_data()?;
    let target = data.targets.get(&lwjgl).ok_or_else(|| {
        anyhow!(
            "不支持 LWJGL {lwjgl}（只支持 {}）",
            data.targets
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join(" / ")
        )
    })?;
    Ok(Target {
        lwjgl,
        java_major: version.json.required_java_major(),
        inputs: target.inputs.clone(),
        outputs: target.outputs.clone(),
    })
}

/// 安装器清单里的官方库 → 下载计划。
fn input_files(root: &Path, inputs: &[Library]) -> Result<Vec<PlannedFile>> {
    let libraries = libraries_dir(root);
    let mut files = Vec::new();
    for library in inputs {
        let downloads = library
            .downloads
            .as_ref()
            .with_context(|| format!("安装器清单缺少 {} 的下载信息", library.name))?;
        if let Some(artifact) = &downloads.artifact {
            files.push(input_file(&libraries, &library.name, None, artifact)?);
        }
        if let Some(classifiers) = &downloads.classifiers {
            for (classifier, artifact) in classifiers {
                files.push(input_file(
                    &libraries,
                    &library.name,
                    Some(classifier),
                    artifact,
                )?);
            }
        }
    }
    Ok(files)
}

fn input_file(
    libraries: &Path,
    name: &str,
    classifier: Option<&str>,
    artifact: &Artifact,
) -> Result<PlannedFile> {
    let coordinate = match classifier {
        Some(classifier) => format!("{name}:{classifier}"),
        None => name.to_string(),
    };
    let url = artifact
        .url
        .clone()
        .filter(|url| !url.trim().is_empty())
        .with_context(|| format!("{coordinate} 没有下载地址"))?;
    let relative = artifact
        .path
        .clone()
        .filter(|path| !path.trim().is_empty())
        .unwrap_or_else(|| lib_name_to_path(&coordinate));
    Ok(PlannedFile {
        url: Some(url),
        save_to: libraries.join(&relative),
        checksum: artifact.sha1.clone().map(Checksum::sha1),
        size: artifact.size,
        name: base_name(&relative),
    })
}

/// 把清单列出的官方库下载到 `libraries/`。
async fn download_inputs(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    target: &Target,
    ctx: &TaskContext,
) -> Result<()> {
    let planned = input_files(&options.root_path, &target.inputs)?;
    download_planned(&options.game, downloads, "下载所需库", planned, ctx).await
}

static INSTALLER_SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn temp_installer_jar() -> PathBuf {
    let sequence = INSTALLER_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    std::env::temp_dir().join(format!(
        "dmcl-lwjgl2-ime-fix-{}-{sequence}.jar",
        std::process::id()
    ))
}

/// 用匹配的 Java 运行嵌入的 installer jar。
async fn run_installer(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    target: &Target,
    requires: &[PatchRequirement],
    ctx: &TaskContext,
) -> Result<VersionJsonPatch> {
    let java = options
        .java_for_or_install(target.java_major, None, downloads, ctx)
        .await?;
    let jar_path = temp_installer_jar();
    tokio::fs::write(&jar_path, dmcl_lwjgl2_ime_fix::installer_jar())
        .await
        .with_context(|| format!("无法写入 {}", jar_path.display()))?;
    let result = CommandTask::new(java.as_os_str().to_os_string())
        .arg("-jar")
        .arg(jar_path.as_os_str())
        .arg("--minecraft-dir")
        .arg(options.root_path.as_os_str())
        .arg("--lwjgl-version")
        .arg(target.lwjgl.as_str())
        .run((), ctx.clone())
        .await;
    let _ = tokio::fs::remove_file(&jar_path).await;
    result.with_context(|| format!("运行安装器失败（LWJGL {}）", target.lwjgl))?;
    Ok(patch_for(target, requires))
}

/// 模板里的库列表就是需要应用的 patch。
fn patch_for(target: &Target, requires: &[PatchRequirement]) -> VersionJsonPatch {
    VersionJsonPatch {
        id: BUILTIN_PATCH.id.to_string(),
        name: BUILTIN_PATCH.name.to_string(),
        version: PATCH_VERSION.to_string(),
        libraries: target.outputs.clone(),
        tweakers: Vec::new(),
        main_class: None,
        kind: None,
        release_time: None,
        arguments: None,
        requires: requires.to_vec(),
        conflicts: BUILTIN_PATCH.conflicts(),
    }
}

/// 创建内置补丁任务：依次解析安装器清单、下载所需库并运行安装器。
fn lwjgl2_ime_fix_task(context: BuiltinPatchContext) -> BuiltinPatchTask {
    let options = context.options;
    let downloads = context.downloads;
    Box::new(task_fn(
        move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
            let options = options.clone();
            let downloads = downloads.clone();
            async move { install_lwjgl2_ime_fix(&options, &downloads, &version, &ctx).await }
        },
    ))
}

/// 顺序执行各步骤并返回要应用的 patch；任务图会把步骤拆成并行任务。
pub async fn install_lwjgl2_ime_fix(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    version: &ResolvedVersion,
    ctx: &TaskContext,
) -> Result<VersionJsonPatch> {
    let target = resolve_target(version)?;
    let requires = concrete_requirements(&version.json)
        .ok_or_else(|| anyhow!("无法确定当前版本的 LWJGL 依赖"))?;
    download_inputs(options, downloads, &target, ctx).await?;
    run_installer(options, downloads, &target, &requires, ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::patch::release_requirements_match;

    fn library(name: &str, rules: Option<Vec<dmcl_mcmeta::vanilla::Rule>>) -> Library {
        Library {
            name: name.to_string(),
            rules,
            ..Default::default()
        }
    }

    fn rule_osx() -> Vec<dmcl_mcmeta::vanilla::Rule> {
        serde_json::from_value(serde_json::json!([{"action": "allow", "os": {"name": "osx"}}]))
            .unwrap()
    }

    fn rule_not_osx() -> Vec<dmcl_mcmeta::vanilla::Rule> {
        serde_json::from_value(serde_json::json!([
            {"action": "allow"},
            {"action": "disallow", "os": {"name": "osx"}}
        ]))
        .unwrap()
    }

    #[test]
    fn availability_covers_the_lwjgl2_era_only() {
        let requirements = BUILTIN_PATCH.requirements();
        // 1.1 才开始接受并显示中文；更早的版本游戏本身会丢弃中文。
        assert!(!release_requirements_match(&requirements, "2011-11-17"));
        assert!(!release_requirements_match(&requirements, "2012-01-10"));
        // 1.1 / 1.12.2 是两端正式版。
        assert!(release_requirements_match(&requirements, "2012-01-11"));
        assert!(release_requirements_match(&requirements, "2017-09-18"));
        assert!(!release_requirements_match(&requirements, "2017-09-19"));
        // 版本清单给的是完整时间戳。
        assert!(release_requirements_match(
            &requirements,
            "2012-01-11T22:00:00+00:00"
        ));
    }

    #[test]
    fn the_non_macos_entry_decides_the_supported_line() {
        let libraries = vec![
            library(
                "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
                Some(rule_not_osx()),
            ),
            library(
                "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209",
                Some(rule_not_osx()),
            ),
            library(
                "org.lwjgl.lwjgl:lwjgl:2.9.2-nightly-20140822",
                Some(rule_osx()),
            ),
            library(
                "org.lwjgl.lwjgl:lwjgl-platform:2.9.2-nightly-20140822",
                Some(rule_osx()),
            ),
        ];
        assert_eq!(
            official_lwjgl_version(&libraries).unwrap(),
            "2.9.4-nightly-20150209"
        );
        assert!(is_supported(&libraries));
    }

    #[test]
    fn unsupported_lines_and_missing_libraries_are_rejected() {
        let lwjgl3 = vec![library("org.lwjgl:lwjgl:3.3.1", None)];
        let err = official_lwjgl_version(&lwjgl3).unwrap_err();
        assert!(err.to_string().contains("LWJGL 3"), "{err}");
        assert!(!is_supported(&lwjgl3));

        let unsupported = vec![
            library("org.lwjgl.lwjgl:lwjgl:2.9.2-nightly-20140822", None),
            library(
                "org.lwjgl.lwjgl:lwjgl-platform:2.9.2-nightly-20140822",
                None,
            ),
        ];
        assert_eq!(
            official_lwjgl_version(&unsupported).unwrap(),
            "2.9.2-nightly-20140822"
        );
        assert!(!is_supported(&unsupported));
    }

    #[test]
    fn the_embedded_installer_lists_all_supported_lines_and_templates() {
        let data = installer_data().unwrap();
        let targets: Vec<_> = data.targets.keys().map(String::as_str).collect();
        assert_eq!(
            targets,
            [
                "2.9.0",
                "2.9.1",
                "2.9.1-nightly-20131120",
                "2.9.3",
                "2.9.4-nightly-20150209",
            ]
        );

        for (lwjgl, target) in &data.targets {
            assert!(!target.inputs.is_empty(), "{lwjgl}");
            for library in &target.outputs {
                assert!(
                    library.name.contains(&format!("-{PATCH_VERSION}-ime-fix")),
                    "{}: {}",
                    lwjgl,
                    library.name
                );
                let downloads = library.downloads.as_ref().unwrap();
                let artifacts = downloads
                    .artifact
                    .iter()
                    .chain(downloads.classifiers.iter().flat_map(|map| map.values()));
                for artifact in artifacts {
                    assert_eq!(artifact.url.as_deref(), Some(""));
                    assert!(artifact.path.is_some());
                    assert!(artifact.sha1.is_some());
                    assert!(artifact.size.is_some());
                }
            }

            let platform = target
                .outputs
                .iter()
                .find(|library| library.name.starts_with("org.lwjgl.lwjgl:lwjgl-platform:"))
                .unwrap();
            let downloads = platform.downloads.as_ref().unwrap();
            let classifiers = downloads.classifiers.as_ref().unwrap();
            assert!(classifiers.contains_key("natives-linux"));
            assert!(classifiers.contains_key("natives-windows"));
            if *lwjgl == "2.9.3" || *lwjgl == "2.9.4-nightly-20150209" {
                assert!(downloads.artifact.is_some());
            } else {
                assert!(downloads.artifact.is_none());
            }
        }
    }

    #[test]
    fn input_files_cover_artifacts_and_both_native_classifiers() {
        let data = installer_data().unwrap();
        let root = std::env::temp_dir().join("dmcl-ime-fix-inputs");
        let libraries = libraries_dir(&root);

        let modern = input_files(&root, &data.targets["2.9.4-nightly-20150209"].inputs).unwrap();
        assert_eq!(modern.len(), 4);
        for file in &modern {
            assert!(file.url.is_some());
            assert!(file.save_to.starts_with(&libraries));
            assert!(file.checksum.is_some());
            assert!(file.size.is_some());
        }
        let names: Vec<_> = modern.iter().map(|file| file.name.as_str()).collect();
        assert!(names.contains(&"lwjgl-2.9.4-nightly-20150209.jar"));
        assert!(names.contains(&"lwjgl-platform-2.9.4-nightly-20150209.jar"));
        assert!(names.contains(&"lwjgl-platform-2.9.4-nightly-20150209-natives-linux.jar"));
        assert!(names.contains(&"lwjgl-platform-2.9.4-nightly-20150209-natives-windows.jar"));

        let legacy = input_files(&root, &data.targets["2.9.1"].inputs).unwrap();
        assert_eq!(legacy.len(), 3);
    }

    #[test]
    fn the_patch_keeps_the_template_shaped_libraries_and_concrete_requirements() {
        let data = installer_data().unwrap();
        let target = Target {
            lwjgl: "2.9.1".to_string(),
            java_major: 8,
            inputs: Vec::new(),
            outputs: data.targets["2.9.1"].outputs.clone(),
        };
        let base: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.7.10",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.1"}]
        }))
        .unwrap();
        let requires = concrete_requirements(&base).unwrap();
        let patch = patch_for(&target, &requires);
        assert_eq!(patch.id, "lwjgl2-ime-fix");
        assert_eq!(patch.name, "LWJGL2 IME Fix");
        assert_eq!(patch.version, PATCH_VERSION);
        assert_eq!(patch.libraries.len(), target.outputs.len());
        assert_eq!(
            patch.requires,
            vec![
                PatchRequirement::minecraft_equals("1.7.10"),
                PatchRequirement::library(
                    "org.lwjgl.lwjgl:lwjgl",
                    Some(VersionConstraint::exact("2.9.1"))
                ),
            ]
        );

        let modern: VersionJson = serde_json::from_value(serde_json::json!({
            "id": "1.8.9",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"}]
        }))
        .unwrap();
        let modern_requires = concrete_requirements(&modern).unwrap();
        assert_ne!(requires, modern_requires);
        assert_eq!(
            modern_requires.last(),
            Some(&PatchRequirement::library(
                "org.lwjgl.lwjgl:lwjgl",
                Some(VersionConstraint::exact("2.9.4-nightly-20150209"))
            ))
        );
    }
}
