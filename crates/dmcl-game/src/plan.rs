//! 规划：给定版本引用和具体字段，算出「这个版本需要哪些文件」。
//!
//! 这一层是**纯函数**：不碰网络、不碰磁盘，所以规则过滤、困难库、natives 分类器、
//! 虚拟资源目录、跳过音乐这些判断都能被穷举单测覆盖。
//!
//! 产出的 [`PlannedFile::url`] 仍然是文档里的真实地址，真正下载时才由
//! [`dmcl_mirror::Source::candidates`] 展开成候选地址。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use dmcl_download::{Checksum, DownloadItem};
use dmcl_mcmeta::layout::{
    assets_index_path, assets_objects_dir, assets_virtual_dir, libraries_dir, resources_dir,
};
use dmcl_mcmeta::maven::{lib_name_get_name, lib_name_get_version, lib_name_to_path};
use dmcl_mcmeta::os::{Arch, Os};
use dmcl_mcmeta::vanilla::{
    Artifact, AssetIndexFile, AssetIndexRef, Library, RuleContext, VersionDownloads,
    asset_object_url, maven_library_url, rules_allow, version_is_higher,
};

use crate::options::GameFilesOptions;
use crate::version::{ResolvedVersion, VersionRef, main_jar_path_for};

/// 一个计划中的下载项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedFile {
    /// 下载地址（官方或第三方）；`None` 表示只能检查本地文件，不能补齐。
    /// 无法从网络补下载（例如安装器内嵌的库）。
    pub url: Option<String>,
    /// 目标路径。
    pub save_to: PathBuf,
    /// 期望的校验值（由 SHA-1 摘要构造，Minecraft 文档里给的就是 sha1）。
    pub checksum: Option<Checksum>,
    pub size: Option<u64>,
    /// 进度里显示的名字。
    pub name: String,
}

impl PlannedFile {
    /// 变成真正的下载项：这里才按镜像策略展开成**候选地址**。
    ///
    /// `url = None` 时得到没有候选地址的下载项，下载层只会检查本地文件，缺失就报错。
    pub fn into_item(self, options: &GameFilesOptions) -> DownloadItem {
        let item = match self.url.as_deref() {
            Some(url) => DownloadItem::from_source(url, &self.save_to, &options.source),
            None => DownloadItem::new(Vec::<String>::new(), &self.save_to),
        };
        item.with_checksum(self.checksum)
            .with_size(self.size)
            .named(self.name)
    }
}

/// 路径的最后一段（用于进度显示）。
pub fn base_name(path: impl AsRef<Path>) -> String {
    let path = path.as_ref();
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 客户端 jar（`downloads.client`）。
pub fn plan_client_jar(
    reference: &VersionRef,
    downloads: Option<&VersionDownloads>,
    jar: Option<&str>,
) -> Option<PlannedFile> {
    let client = downloads?.client.as_ref()?;
    let url = client.url.clone()?;
    let save_to = main_jar_path_for(reference, jar);
    let name = base_name(&save_to);
    Some(PlannedFile {
        url: Some(url),
        save_to,
        checksum: client.sha1.clone().map(Checksum::sha1),
        size: client.size,
        name,
    })
}

/// 资源索引本身（`assets/indexes/<id>.json`）。
pub fn plan_assets_index(
    reference: &VersionRef,
    asset_index: Option<&AssetIndexRef>,
) -> Option<PlannedFile> {
    let index = asset_index?;
    let id = index.id.as_deref().unwrap_or("");
    if id.is_empty() {
        return None;
    }
    let url = index.url.clone()?;
    Some(PlannedFile {
        url: Some(url),
        save_to: assets_index_path(&reference.root, id),
        checksum: index.sha1.clone().map(Checksum::sha1),
        size: index.size,
        name: format!("{id}.json"),
    })
}

/// 库条目里该平台 natives jar 对应的 artifact。
///
/// 先按替换过 `${arch}` 的名字找，找不到再退回原名（有些版本的 `natives`
/// 与 `classifiers` 用的名字并不完全一致）。
pub fn native_artifact(lib: &Library, os: Os, arch: Arch) -> Option<&Artifact> {
    let raw = lib.natives.as_ref()?.get(os.mc_name())?;
    let resolved = raw.replace("${arch}", arch.mc_bits());
    let classifiers = lib.downloads.as_ref()?.classifiers.as_ref()?;
    classifiers
        .get(&resolved)
        .or_else(|| classifiers.get(raw.as_str()))
}

/// 文档给出的库级校验值里，取**最强**的一个（sha512 > sha256 > sha1 > md5）。
///
/// Fabric 之类的加载器会把校验值直接写在库条目上；Minecraft 自己的 `downloads`
/// 只给 sha1。没有校验值就返回 `None`（交给大小 / 存在性判断）。
fn lib_checksum(lib: &Library) -> Option<Checksum> {
    if let Some(hex) = &lib.sha512 {
        return Some(Checksum::sha512(hex.clone()));
    }
    if let Some(hex) = &lib.sha256 {
        return Some(Checksum::sha256(hex.clone()));
    }
    if let Some(hex) = &lib.sha1 {
        return Some(Checksum::sha1(hex.clone()));
    }
    lib.md5.clone().map(Checksum::md5)
}

/// 库文件（**不含** natives 分类器 jar；natives 由 [`plan_native_jars`] 单独规划，
/// 因为它依赖启动时选中的 java 架构）。
///
/// 按启动 classpath 的语义，同键只取版本最高的条目。
pub fn plan_libraries(reference: &VersionRef, libraries: &[Library]) -> Vec<PlannedFile> {
    let libraries_dir = libraries_dir(&reference.root);
    let rules = RuleContext::current();

    library_winners(libraries, &rules)
        .into_iter()
        .map(|lib| plan_library(&libraries_dir, lib))
        .collect()
}

/// 规则过滤后保留每个声明坐标（按落盘路径去重），不做同键最高版本去重。
///
/// 安装器 processor 的 classpath 会点名具体版本（同一个 artifact 的不同版本可能被
/// 不同 processor 同时需要），所以安装器依赖要用这个规划，而不是 [`plan_libraries`]。
pub fn plan_libraries_all(reference: &VersionRef, libraries: &[Library]) -> Vec<PlannedFile> {
    let libraries_dir = libraries_dir(&reference.root);
    let rules = RuleContext::current();
    let mut seen = std::collections::BTreeSet::new();
    let mut planned = Vec::new();

    for lib in libraries {
        if !rules_allow(&lib.rules, &rules) || is_natives_only(lib) {
            continue;
        }
        let file = plan_library(&libraries_dir, lib);
        if seen.insert(file.save_to.clone()) {
            planned.push(file);
        }
    }
    planned
}

fn is_natives_only(lib: &Library) -> bool {
    lib.downloads.as_ref().is_some_and(|downloads| {
        downloads.artifact.is_none()
            && downloads
                .classifiers
                .as_ref()
                .is_some_and(|classifiers| !classifiers.is_empty())
    })
}

fn plan_library(libraries_dir: &Path, lib: &Library) -> PlannedFile {
    let coord = lib.name.as_str();
    let lib_path = lib_name_to_path(coord);

    // 有 artifact 的「普通库」：用文档里给的地址；地址为空时只检查本地文件。
    if let Some(artifact) = lib.downloads.as_ref().and_then(|d| d.artifact.as_ref()) {
        // `path` 是仓库里的相对路径；极少数文档不带它，这时按 maven 坐标推导
        let relative = artifact
            .path
            .clone()
            .unwrap_or_else(|| lib_name_to_path(coord));
        let url = artifact.url.clone().filter(|url| !url.trim().is_empty());
        return PlannedFile {
            url,
            save_to: libraries_dir.join(&relative),
            checksum: artifact.sha1.clone().map(Checksum::sha1),
            size: artifact.size,
            name: base_name(&relative),
        };
    }

    // 没有 artifact 的库按 maven 坐标拼本地路径。
    // 显式给了 `downloads` 块却没有 artifact（例如 1.12.2 Forge 的 `{}`）时，
    // 文件由加载器安装器铺好，只能检查本地、不能从仓库补下载。
    let url = match lib.url.as_deref() {
        Some(base) => Some(format!("{}/{lib_path}", base.trim_end_matches('/'))),
        None if lib.downloads.is_some() => None,
        None => Some(maven_library_url(&lib_path)),
    };
    PlannedFile {
        url,
        save_to: libraries_dir.join(&lib_path),
        checksum: lib_checksum(lib),
        size: None,
        name: base_name(&lib_path),
    }
}

/// rules 过滤后每个库键（`group:artifact:classifier`）只留一份：版本号高者胜，
/// 版本相同或无法比较时保留先出现的，与启动拼 classpath 的选择一致。
///
/// 只有 natives 分类器的条目不进 classpath，也不参与竞争。
fn library_winners<'a>(libraries: &'a [Library], rules: &RuleContext) -> Vec<&'a Library> {
    let mut winners: Vec<&Library> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();

    for lib in libraries {
        if !rules_allow(&lib.rules, rules) {
            continue;
        }
        if is_natives_only(lib) {
            continue;
        }

        let key = lib_name_get_name(&lib.name);
        match positions.get(&key) {
            Some(&index) => {
                if version_is_higher(&lib.name, &winners[index].name) {
                    winners[index] = lib;
                }
            }
            None => {
                positions.insert(key, winners.len());
                winners.push(lib);
            }
        }
    }

    winners
}

/// 当前平台生效的 natives 分类器：同一库键只留版本最高的条目，版本相同（或无法比较）
/// 时保留先出现的。
///
/// 只考虑能解析出当前 `os` / `arch` 分类器的条目，避免同键的高版本条目没有当前平台的
/// natives 时把真正可用的低版本条目挤掉。
fn native_candidates<'a>(
    libraries: &'a [Library],
    rules: &RuleContext,
    os: Os,
    arch: Arch,
) -> Vec<(&'a Library, &'a Artifact)> {
    let mut candidates: Vec<(&Library, &Artifact)> = Vec::new();
    let mut positions: BTreeMap<String, usize> = BTreeMap::new();

    for lib in libraries {
        if !rules_allow(&lib.rules, rules) {
            continue;
        }
        let Some(artifact) = native_artifact(lib, os, arch) else {
            continue;
        };
        let key = lib_name_get_name(&lib.name);
        match positions.get(&key) {
            Some(&index) => {
                if version_is_higher(&lib.name, &candidates[index].0.name) {
                    candidates[index] = (lib, artifact);
                }
            }
            None => {
                positions.insert(key, candidates.len());
                candidates.push((lib, artifact));
            }
        }
    }

    candidates
}

/// 同键的 classpath 库与当前平台 natives 版本不一致的条目：
/// `(库键, classpath 版本, natives 版本)`。
///
/// 只用于启动前提示；两边的选择逻辑仍是各自取最高版本，不因不一致而改选。
pub(crate) fn native_version_mismatches(
    libraries: &[Library],
    os: Os,
    arch: Arch,
) -> Vec<(String, String, String)> {
    let rules = RuleContext::current();
    let natives: BTreeMap<String, &Library> = native_candidates(libraries, &rules, os, arch)
        .into_iter()
        .map(|(lib, _)| (lib_name_get_name(&lib.name), lib))
        .collect();

    let mut mismatches = Vec::new();
    for lib in library_winners(libraries, &rules) {
        let key = lib_name_get_name(&lib.name);
        let Some(native) = natives.get(&key) else {
            continue;
        };
        // 两个方向都比不过去就视为同一版本（含无法比较），不报警。
        if version_is_higher(&lib.name, &native.name) || version_is_higher(&native.name, &lib.name)
        {
            mismatches.push((
                key,
                lib_name_get_version(&lib.name),
                lib_name_get_version(&native.name),
            ));
        }
    }
    mismatches
}

/// natives 分类器 jar（按 java 架构 `arch` 选分类器）。
///
/// 与普通库分开规划：natives 只有在启动时选好 java、知道架构后才能确定要哪一个。
/// 文档里没给下载地址的 jar（安装器或补丁在本地生成）只检查本地文件：存在且校验
/// 通过就跳过，缺失或内容不符时由下载层报错。
pub fn plan_native_jars(
    reference: &VersionRef,
    libraries: &[Library],
    os: Os,
    arch: Arch,
) -> Vec<PlannedFile> {
    let libraries_dir = libraries_dir(&reference.root);
    let rules = RuleContext::current();
    let mut planned = Vec::new();

    for (_, artifact) in native_candidates(libraries, &rules, os, arch) {
        let Some(path) = artifact.path.clone() else {
            // 连本地路径都没有的条目无法检查，直接跳过
            continue;
        };
        planned.push(PlannedFile {
            url: artifact.url.clone().filter(|url| !url.trim().is_empty()),
            save_to: libraries_dir.join(&path),
            checksum: artifact.sha1.clone().map(Checksum::sha1),
            size: artifact.size,
            name: base_name(&path),
        });
    }

    planned
}

/// 需要解压的 natives jar（路径 + 显示名），按 java 架构 `arch` 选分类器。
pub fn plan_natives(
    reference: &VersionRef,
    libraries: &[Library],
    os: Os,
    arch: Arch,
) -> Vec<(PathBuf, String)> {
    let libraries_dir = libraries_dir(&reference.root);
    let rules = RuleContext::current();
    native_candidates(libraries, &rules, os, arch)
        .into_iter()
        .filter_map(|(_, artifact)| artifact.path.clone())
        .map(|path| {
            let name = base_name(&path);
            (libraries_dir.join(path), name)
        })
        .collect()
}

/// 资源对象。
pub fn plan_asset_objects(
    reference: &VersionRef,
    asset_index_id: &str,
    index: &AssetIndexFile,
    options: &GameFilesOptions,
) -> Vec<PlannedFile> {
    let virtual_dir = assets_virtual_dir(&reference.root, asset_index_id);
    let objects_dir = assets_objects_dir(&reference.root);
    let mut planned = Vec::new();

    for (key, asset) in &index.objects {
        if options.skip_music && is_music(key) {
            continue;
        }
        // hash 太短（脏数据）时跳过
        let Some(relative) = asset.path() else {
            continue;
        };
        // `virtual` 索引用虚拟目录，`map_to_resources`（pre-1.6）用根目录的
        // `resources`，其余用 objects 目录。
        let save_to = if index.is_virtual() {
            virtual_dir.join(key)
        } else if index.is_map_to_resources() {
            resources_dir(&reference.root).join(key)
        } else {
            objects_dir.join(&relative)
        };
        planned.push(PlannedFile {
            url: Some(asset_object_url(&relative)),
            save_to,
            checksum: Some(Checksum::sha1(asset.hash.clone())),
            size: Some(asset.size),
            name: base_name(key),
        });
    }

    planned
}

/// 这个版本需要的全部文件：客户端 jar + 库 + 资源索引文件（+ 给了 `index` 时的资源对象）。
///
/// `asset_index` 是单独加载的文档：
/// * `None` 表示本地还没有索引（此时计划里仍然包含索引文件本身）；
/// * `Some` 才规划资源对象。
pub fn plan_files(
    version: &ResolvedVersion,
    asset_index: Option<&AssetIndexFile>,
    options: &GameFilesOptions,
) -> Vec<PlannedFile> {
    let reference = &version.reference;
    let json = &version.json;

    let mut files = Vec::new();
    if let Some(client) = plan_client_jar(reference, json.downloads.as_ref(), json.jar.as_deref()) {
        files.push(client);
    }
    files.extend(plan_libraries(reference, &json.libraries));
    if let Some(index_file) = plan_assets_index(reference, json.asset_index.as_ref()) {
        files.push(index_file);
    }
    if let Some(index) = asset_index {
        files.extend(plan_asset_objects(
            reference,
            json.asset_index_id(),
            index,
            options,
        ));
    }
    files
}

/// `*.ogg` 就是音乐 / 音效。
fn is_music(key: &str) -> bool {
    Path::new(key)
        .extension()
        .map(|extension| extension == "ogg")
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::source::download_source;
    use dmcl_mcmeta::vanilla::VersionJson;
    use dmcl_mirror::MirrorPolicy;

    fn reference() -> VersionRef {
        VersionRef::new("/mc", "1.20.1")
    }

    fn options() -> GameFilesOptions {
        GameFilesOptions::new(download_source(MirrorPolicy::MirrorFirst))
    }

    fn version(json: &str) -> VersionJson {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn client_jar_and_asset_index_are_planned() {
        let reference = reference();
        let options = options();
        let json = version(
            r#"{
                "downloads": {"client": {"url": "https://piston-data.mojang.com/v1/objects/x/client.jar",
                                          "sha1": "cafe", "size": 100}},
                "assetIndex": {"id": "5", "sha1": "beef", "size": 20,
                                "url": "https://piston-meta.mojang.com/v1/packages/beef/5.json"}
            }"#,
        );

        let client =
            plan_client_jar(&reference, json.downloads.as_ref(), json.jar.as_deref()).unwrap();
        assert_eq!(
            client.url.as_deref(),
            Some("https://piston-data.mojang.com/v1/objects/x/client.jar")
        );
        assert_eq!(
            client.save_to,
            PathBuf::from("/mc/versions/1.20.1/1.20.1.jar")
        );
        assert_eq!(client.size, Some(100));
        // 客户端 jar 是 piston-data 对象，bmclapi 按对象哈希镜像
        assert_eq!(
            client.into_item(&options).urls,
            vec![
                "https://bmclapi2.bangbang93.com/v1/objects/x/client.jar".to_string(),
                "https://piston-data.mojang.com/v1/objects/x/client.jar".to_string(),
            ]
        );

        let index = plan_assets_index(&reference, json.asset_index.as_ref()).unwrap();
        assert_eq!(
            index.url.as_deref(),
            Some("https://piston-meta.mojang.com/v1/packages/beef/5.json")
        );
        assert_eq!(index.save_to, PathBuf::from("/mc/assets/indexes/5.json"));
        assert_eq!(
            index.into_item(&options).urls,
            vec![
                "https://bmclapi2.bangbang93.com/v1/packages/beef/5.json".to_string(),
                "https://piston-meta.mojang.com/v1/packages/beef/5.json".to_string(),
            ]
        );
    }

    #[test]
    fn client_jar_is_saved_to_the_main_jar_path() {
        let reference = reference();
        let json = version(
            r#"{
                "jar": "base",
                "downloads": {"client": {"url": "https://piston-data.mojang.com/v1/objects/x/client.jar",
                                          "sha1": "cafe", "size": 100}}
            }"#,
        );

        let client =
            plan_client_jar(&reference, json.downloads.as_ref(), json.jar.as_deref()).unwrap();
        assert_eq!(client.save_to, PathBuf::from("/mc/versions/base/base.jar"));
        assert_eq!(client.name, "base.jar");
    }

    #[test]
    fn libraries_cover_normal_difficult_and_forge_cases() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [
                    {"name": "normal:lib:1", "downloads": {"artifact": {
                        "url": "https://libraries.minecraft.net/normal/lib/1/lib-1.jar",
                        "path": "normal/lib/1/lib-1.jar", "sha1": "a", "size": 5}}},
                    {"name": "difficult:lib:2"},
                    {"name": "reposed:lib:3", "url": "https://maven.example.com/repo/"},
                    {"name": "net.minecraftforge:forge:1.20.1-47.2.0", "url": "https://maven.minecraftforge.net/"},
                    {"name": "net.minecraftforge:forge-extras:1.12.2-14.23.5.2864", "downloads": {}},
                    {"name": "org.lwjgl:lwjgl:3.3.1",
                     "downloads": {"classifiers": {"natives-linux": {"path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar"}}}},
                    {"name": "skipped:lib:9", "rules": [{"action": "allow", "os": {"name": "plan9"}}]},
                    {"name": "empty:url:1",
                     "downloads": {"artifact": {"url": "", "path": "empty/url/1/url-1.jar"}}},
                    {"name": "old:lib:4", "downloads": {"artifact": {"url": "https://example.com/x.jar"}}}
                ]
            }"#,
        );

        let planned = plan_libraries(&reference, &json.libraries);
        let names: Vec<&str> = planned.iter().map(|file| file.name.as_str()).collect();
        assert_eq!(
            names,
            vec![
                "lib-1.jar",
                "lib-2.jar",
                "lib-3.jar",
                "forge-1.20.1-47.2.0.jar",
                "forge-extras-1.12.2-14.23.5.2864.jar",
                "url-1.jar",
                "lib-4.jar"
            ]
        );

        // 普通库：用文档里的地址
        assert_eq!(
            planned[0].url.as_deref(),
            Some("https://libraries.minecraft.net/normal/lib/1/lib-1.jar")
        );
        // 没有仓库地址的困难库：走官方库仓库
        assert_eq!(
            planned[1].url.as_deref(),
            Some("https://libraries.minecraft.net/difficult/lib/2/lib-2.jar")
        );
        assert_eq!(
            planned[1].save_to,
            PathBuf::from("/mc/libraries/difficult/lib/2/lib-2.jar")
        );
        // 自带仓库地址的困难库：仓库地址不认得，原样拼上去
        assert_eq!(
            planned[2].url.as_deref(),
            Some("https://maven.example.com/repo/reposed/lib/3/lib-3.jar")
        );
        // forge 的困难库同样按 {url}/{lib_path} 下载（不再跳过）
        assert_eq!(
            planned[3].url.as_deref(),
            Some(
                "https://maven.minecraftforge.net/net/minecraftforge/forge/1.20.1-47.2.0/forge-1.20.1-47.2.0.jar"
            )
        );
        // `downloads: {}` 的 Forge 库也进入计划：安装器负责铺文件，只检查本地
        assert_eq!(planned[4].url, None);
        assert_eq!(
            planned[4].save_to,
            PathBuf::from(
                "/mc/libraries/net/minecraftforge/forge-extras/1.12.2-14.23.5.2864/forge-extras-1.12.2-14.23.5.2864.jar"
            )
        );
        // 只有 natives 分类器的库不生成普通库计划
        assert!(
            !names.iter().any(|name| name.contains("lwjgl")),
            "{names:?}"
        );
        // 规则不通过的库不下
        assert!(!names.iter().any(|name| name.contains("lib-9")));
        // 空 URL 的 artifact 仍然进入计划，只是没有可下载地址（例如 Forge 安装器内嵌的库）
        assert_eq!(planned[5].url, None);
        assert_eq!(
            planned[5].save_to,
            PathBuf::from("/mc/libraries/empty/url/1/url-1.jar")
        );
        // 只给了 url 没给 path 的 artifact：按 maven 坐标推导路径
        assert_eq!(planned[6].url.as_deref(), Some("https://example.com/x.jar"));
        assert_eq!(
            planned[6].save_to,
            PathBuf::from("/mc/libraries/old/lib/4/lib-4.jar")
        );
    }

    #[test]
    fn each_library_key_is_planned_once_with_the_highest_version() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [
                    {"name": "foo:bar:1", "downloads": {"artifact": {
                        "url": "https://libraries.minecraft.net/foo/bar/1/bar-1.jar",
                        "path": "foo/bar/1/bar-1.jar"}}},
                    {"name": "foo:bar:2", "downloads": {"artifact": {
                        "url": "https://libraries.minecraft.net/foo/bar/2/bar-2.jar",
                        "path": "foo/bar/2/bar-2.jar"}}},
                    {"name": "foo:bar:3",
                     "rules": [{"action": "allow", "os": {"name": "plan9"}}],
                     "downloads": {"artifact": {"path": "foo/bar/3/bar-3.jar"}}},
                    {"name": "foo:baz:2",
                     "downloads": {"classifiers": {"natives-linux": {"path": "foo/baz/2/baz-2-natives-linux.jar"}}}},
                    {"name": "foo:baz:1", "downloads": {"artifact": {
                        "url": "https://libraries.minecraft.net/foo/baz/1/baz-1.jar",
                        "path": "foo/baz/1/baz-1.jar"}}}
                ]
            }"#,
        );

        let planned = plan_libraries(&reference, &json.libraries);
        let names: Vec<&str> = planned.iter().map(|file| file.name.as_str()).collect();
        // 只有当前 rules 通过的最高版本；natives-only 条目不参与竞争
        assert_eq!(names, ["bar-2.jar", "baz-1.jar"]);
    }

    #[test]
    fn installer_libraries_keep_every_declared_version() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [
                    {"name": "net.minecraftforge:srgutils:0.4.3", "downloads": {"artifact": {
                        "url": "https://maven.minecraftforge.net/srgutils-0.4.3.jar",
                        "path": "net/minecraftforge/srgutils/0.4.3/srgutils-0.4.3.jar"}}},
                    {"name": "net.minecraftforge:srgutils:0.5.6", "downloads": {"artifact": {
                        "url": "https://maven.minecraftforge.net/srgutils-0.5.6.jar",
                        "path": "net/minecraftforge/srgutils/0.5.6/srgutils-0.5.6.jar"}}},
                    {"name": "net.minecraftforge:srgutils:0.5.6", "downloads": {"artifact": {
                        "url": "https://maven.minecraftforge.net/srgutils-0.5.6.jar",
                        "path": "net/minecraftforge/srgutils/0.5.6/srgutils-0.5.6.jar"}}},
                    {"name": "foo:bar:3",
                     "rules": [{"action": "allow", "os": {"name": "plan9"}}],
                     "downloads": {"artifact": {"path": "foo/bar/3/bar-3.jar"}}},
                    {"name": "foo:native:2",
                     "downloads": {"classifiers": {"natives-linux": {"path": "foo/native/2/native-2.jar"}}}}
                ]
            }"#,
        );

        let all = plan_libraries_all(&reference, &json.libraries);
        let names: Vec<&str> = all.iter().map(|file| file.name.as_str()).collect();
        // processor classpath 点名具体版本：同键各版本都要保留，规则过滤、重复项与 natives-only 仍排除
        assert_eq!(names, ["srgutils-0.4.3.jar", "srgutils-0.5.6.jar"]);
        assert_eq!(
            all[0].save_to,
            PathBuf::from("/mc/libraries/net/minecraftforge/srgutils/0.4.3/srgutils-0.4.3.jar")
        );
    }

    #[test]
    fn natives_are_planned_and_collected_for_extraction() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [
                    {
                        "name": "org.lwjgl:lwjgl:3.3.1",
                        "natives": { "linux": "natives-linux" },
                        "downloads": {
                            "artifact": {
                                "url": "https://libraries.minecraft.net/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar",
                                "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar"
                            },
                            "classifiers": {
                                "natives-linux": {
                                    "url": "https://libraries.minecraft.net/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar",
                                    "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar"
                                }
                            }
                        }
                    },
                    {
                        "name": "arch:lib:1",
                        "natives": { "linux": "natives-linux-${arch}" },
                        "downloads": {
                            "classifiers": {
                                "natives-linux-64": {
                                    "url": "https://libraries.minecraft.net/arch/lib/1/arch-1-natives-linux-64.jar",
                                    "path": "arch/lib/1/arch-1-natives-linux-64.jar"
                                }
                            }
                        }
                    }
                ]
            }"#,
        );

        let (os, arch) = (Os::current(), Arch::X86_64);
        let planned = plan_native_jars(&reference, &json.libraries, os, arch);
        let names: Vec<&str> = planned.iter().map(|file| file.name.as_str()).collect();
        // 平台不匹配的 natives 不下载；`${arch}` 会被替换成 64
        #[cfg(target_os = "linux")]
        {
            assert!(names.contains(&"lwjgl-3.3.1-natives-linux.jar"));
            assert!(names.contains(&"arch-1-natives-linux-64.jar"));
            let natives = plan_natives(&reference, &json.libraries, os, arch);
            assert_eq!(natives.len(), 2);
            assert_eq!(
                natives[0].0,
                PathBuf::from("/mc/libraries/org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar")
            );
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(!names.iter().any(|name| name.contains("natives")));
            assert!(plan_natives(&reference, &json.libraries, os, arch).is_empty());
        }

        // 32 位时 `${arch}` 取 32，找不到对应分类器就不下载
        let planned = plan_native_jars(&reference, &json.libraries, os, Arch::X86);
        assert!(!planned.iter().any(|file| file.name.contains("arch-1")));
    }

    #[test]
    fn each_library_key_gets_one_native_jar() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [
                    {"name": "foo:native:1", "natives": {"linux": "natives-linux"},
                     "downloads": {"classifiers": {"natives-linux": {
                         "url": "https://libraries.minecraft.net/foo/native/1/native-1-natives-linux.jar",
                         "path": "foo/native/1/native-1-natives-linux.jar"}}}},
                    {"name": "foo:native:2", "natives": {"linux": "natives-linux"},
                     "downloads": {"classifiers": {"natives-linux": {
                         "url": "https://libraries.minecraft.net/foo/native/2/native-2-natives-linux.jar",
                         "path": "foo/native/2/native-2-natives-linux.jar"}}}},
                    {"name": "foo:native:3", "natives": {"windows": "natives-windows"},
                     "downloads": {"classifiers": {"natives-windows": {
                         "path": "foo/native/3/native-3-natives-windows.jar"}}}},
                    {"name": "foo:same:1", "natives": {"linux": "natives-linux"},
                     "downloads": {"classifiers": {"natives-linux": {
                         "url": "https://libraries.minecraft.net/foo/same/1/a.jar",
                         "path": "foo/same/1/a.jar"}}}},
                    {"name": "foo:same:1", "natives": {"linux": "natives-linux"},
                     "downloads": {"classifiers": {"natives-linux": {
                         "url": "https://libraries.minecraft.net/foo/same/1/b.jar",
                         "path": "foo/same/1/b.jar"}}}}
                ]
            }"#,
        );

        let planned = plan_native_jars(&reference, &json.libraries, Os::Linux, Arch::X86_64);
        let names: Vec<&str> = planned.iter().map(|file| file.name.as_str()).collect();
        // 高版本胜出；更高版本没有当前平台的 natives 时不影响可用条目；版本相同保留先出现的
        assert_eq!(names, ["native-2-natives-linux.jar", "a.jar"]);

        let natives = plan_natives(&reference, &json.libraries, Os::Linux, Arch::X86_64);
        let paths: Vec<&Path> = natives.iter().map(|(path, _)| path.as_path()).collect();
        assert_eq!(
            paths,
            [
                Path::new("/mc/libraries/foo/native/2/native-2-natives-linux.jar"),
                Path::new("/mc/libraries/foo/same/1/a.jar")
            ]
        );
    }

    #[test]
    fn mismatched_classpath_and_native_versions_are_reported() {
        let json = version(
            r#"{
                "libraries": [
                    {"name": "org.lwjgl:lwjgl:3.3.2", "downloads": {"artifact": {
                        "path": "org/lwjgl/lwjgl/3.3.2/lwjgl-3.3.2.jar"}}},
                    {"name": "org.lwjgl:lwjgl:3.3.1",
                     "natives": {"linux": "natives-linux"},
                     "downloads": {
                         "artifact": {"path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1.jar"},
                         "classifiers": {"natives-linux": {
                             "path": "org/lwjgl/lwjgl/3.3.1/lwjgl-3.3.1-natives-linux.jar"}}}},
                    {"name": "foo:bar:2", "downloads": {"artifact": {"path": "foo/bar/2/bar-2.jar"}}},
                    {"name": "foo:bar:2",
                     "natives": {"linux": "natives-linux"},
                     "downloads": {"classifiers": {"natives-linux": {
                         "path": "foo/bar/2/bar-2-natives-linux.jar"}}}}
                ]
            }"#,
        );

        // 只有版本真正不同的键会出现在结果里；同版本分属两个条目不算不一致
        assert_eq!(
            native_version_mismatches(&json.libraries, Os::Linux, Arch::X86_64),
            [(
                "org.lwjgl:lwjgl".to_string(),
                "3.3.2".to_string(),
                "3.3.1".to_string()
            )]
        );
    }

    #[test]
    fn natives_without_a_download_url_are_still_planned() {
        let reference = reference();
        let json = version(
            r#"{
                "libraries": [{
                    "name": "org.lwjgl:lwjgl-platform:2.9.4",
                    "natives": {"linux": "natives-linux"},
                    "downloads": {"classifiers": {"natives-linux": {
                        "path": "org/lwjgl/lwjgl-platform/2.9.4/lwjgl-platform-2.9.4-natives-linux.jar",
                        "sha1": "cafe"}}}
                }]
            }"#,
        );

        let planned = plan_native_jars(&reference, &json.libraries, Os::Linux, Arch::X86_64);
        assert_eq!(planned.len(), 1);
        // 本地生成的 jar 没有下载地址，但仍要参与完整性检查
        assert_eq!(planned[0].url, None);
        assert_eq!(
            planned[0].save_to,
            PathBuf::from(
                "/mc/libraries/org/lwjgl/lwjgl-platform/2.9.4/lwjgl-platform-2.9.4-natives-linux.jar"
            )
        );
    }

    #[test]
    fn asset_objects_respect_virtual_indexes_and_music_skipping() {
        let reference = reference();
        let options = options().with_skip_music(true);
        let json = version(r#"{"assetIndex": {"id": "legacy"}}"#);

        let index: AssetIndexFile = serde_json::from_str(
            r#"{"virtual": true, "objects": {
                "music/a.ogg": {"hash": "aa11", "size": 1},
                "icons/icon_16x16.png": {"hash": "bb22", "size": 2},
                "bad": {"hash": "c", "size": 3}
            }}"#,
        )
        .unwrap();

        let planned = plan_asset_objects(&reference, json.asset_index_id(), &index, &options);
        let names: Vec<&str> = planned.iter().map(|file| file.name.as_str()).collect();
        // 虚拟索引：音乐被跳过，hash 太短的被跳过
        assert_eq!(names, vec!["icon_16x16.png"]);
        assert_eq!(
            planned[0].save_to,
            PathBuf::from("/mc/assets/virtual/legacy/icons/icon_16x16.png")
        );
        assert_eq!(
            planned[0].url.as_deref(),
            Some("https://resources.download.minecraft.net/bb/bb22")
        );

        // 不跳过音乐 + 非虚拟索引 → 走 objects 目录
        let options = options.with_skip_music(false);
        let index: AssetIndexFile =
            serde_json::from_str(r#"{"objects": {"music/a.ogg": {"hash": "aa11", "size": 1}}}"#)
                .unwrap();
        let planned = plan_asset_objects(&reference, json.asset_index_id(), &index, &options);
        assert_eq!(planned.len(), 1);
        assert_eq!(
            planned[0].save_to,
            PathBuf::from("/mc/assets/objects/aa/aa11")
        );

        // pre-1.6 的资源要铺到根目录的 resources，旧版游戏才能找到贴图与声音
        let index: AssetIndexFile = serde_json::from_str(
            r#"{"map_to_resources": true, "objects": {
                "icons/icon_16x16.png": {"hash": "bb22", "size": 2}
            }}"#,
        )
        .unwrap();
        let planned = plan_asset_objects(&reference, "pre-1.6", &index, &options);
        assert_eq!(planned.len(), 1);
        assert_eq!(
            planned[0].save_to,
            PathBuf::from("/mc/resources/icons/icon_16x16.png")
        );
    }

    /// 没有索引时只规划索引文件本身，不规划资源对象。
    #[test]
    fn plan_files_without_an_asset_index_still_includes_the_index_file() {
        let resolved = ResolvedVersion {
            reference: reference(),
            json: version(
                r#"{
                    "assetIndex": {
                        "id": "5", "sha1": "beef",
                        "url": "https://piston-meta.mojang.com/v1/packages/beef/5.json"
                    }
                }"#,
            ),
            history: None,
            history_error: None,
        };
        let files = plan_files(&resolved, None, &options());
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].name, "5.json");
    }

    #[test]
    fn planned_files_resolve_against_the_configured_mirror() {
        let options = options();
        let planned = PlannedFile {
            url: Some("https://libraries.minecraft.net/a/b.jar".to_string()),
            save_to: PathBuf::from("/mc/libraries/a/b.jar"),
            checksum: Some(Checksum::sha1("abc")),
            size: Some(7),
            name: "b.jar".to_string(),
        };
        let item = planned.into_item(&options);
        assert_eq!(
            item.urls,
            vec![
                "https://bmclapi2.bangbang93.com/maven/a/b.jar".to_string(),
                "https://libraries.minecraft.net/a/b.jar".to_string(),
            ]
        );
        assert_eq!(item.checksum.as_ref().map(|c| c.hex()), Some("abc"));
        assert_eq!(item.size, Some(7));
        assert_eq!(item.name, "b.jar");
    }

    /// 多个镜像源会生成按优先级排列的候选地址。
    #[test]
    fn planned_files_expand_into_mirror_candidates() {
        let options = GameFilesOptions::new(download_source(MirrorPolicy::MirrorFirst));
        let planned = PlannedFile {
            url: Some("https://libraries.minecraft.net/a/b.jar".to_string()),
            save_to: PathBuf::from("/mc/libraries/a/b.jar"),
            checksum: None,
            size: None,
            name: "b.jar".to_string(),
        };
        assert_eq!(
            planned.into_item(&options).urls,
            vec![
                "https://bmclapi2.bangbang93.com/maven/a/b.jar".to_string(),
                "https://libraries.minecraft.net/a/b.jar".to_string(),
            ]
        );
    }
}
