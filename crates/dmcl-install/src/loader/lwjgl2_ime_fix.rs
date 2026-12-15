//! LWJGL 2.9.x 的中文输入补丁（界面名）。
//!
//! 它不是加载器：不改主类、不改启动参数，只把版本里的 LWJGL 换成改写过的副本。
//! 补丁最初来自 <https://github.com/aout1145/lwjgl2-ime-fix>：
//!
//! * 类：`WindowsKeyboard` 把 `WM_CHAR` 送来的字符按「按下」入队，`WindowsDisplay`
//!   在鼠标被抓时切换窗口 IME；`LinuxDisplay` 先过 `XFilterEvent` 再判断窗口，被输入法
//!   消费的按键交给 `LinuxKeyboard` 上屏；
//! * Linux natives：`liblwjgl*.so` 在 `XOpenIM` 之前把 `@im=none` 塞给
//!   `XSetLocaleModifiers`，输入法被整个关掉；这里把该字符串抹成空串；
//! * Windows natives：追加辅助 DLL `lwjgl2_ime_fix.dll` / `lwjgl2_ime_fix64.dll`，供
//!   `WindowsDisplay` 调用窗口 IME 接口。
//!
//! 类必须写进官方 jar 的副本（`META-INF/MANIFEST.MF` 标了 `Sealed: true`，不能另挂一个
//! 补丁 jar），所以安装时用嵌入的补丁 jar 覆盖同名条目；natives 直接改字节。三个产物按
//! Maven 坐标写进 `libraries/`：补丁条目的坐标在版本段后追加 `-<补丁版本>-ime-fix`，类
//! jar 与两个 natives jar 分别落在 `lib_name_to_path(name)`、
//! `lib_name_to_path("<name>:natives-linux")` 与
//! `lib_name_to_path("<name>:natives-windows")`。`-ime-fix` 必须放最末，合并时按版本取高者
//! 才会选中补丁条目；写成 `…-ime-fix-<补丁版本>` 会被当成预发布，反而低于上游版本。
//! `rules` 沿用官方库，`sha1` / `size` 用实际生成的字节现算；产物没有下载地址，启动时只做
//! 本地校验。
//!
//! 补丁 jar 与辅助 DLL 由 [`dmcl_lwjgl2_ime_fix`] 在构建时按 crate 版本对应的 release
//! tag 取回并嵌入；这里只消费它们的字节。

use std::collections::BTreeMap;
use std::io::{Cursor, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use dmcl_download::{hash_bytes, Checksum, DownloadContext, HashAlgorithm};
use dmcl_game::{base_name, download_planned, PlannedFile, ResolvedVersion, VersionRef};
use dmcl_lwjgl2_ime_fix::Patch;
use dmcl_mcmeta::json::JsonMap;
use dmcl_mcmeta::layout::libraries_dir;
use dmcl_mcmeta::maven::{lib_name_get_version, lib_name_to_path};
use dmcl_mcmeta::os::Os;
use dmcl_mcmeta::vanilla::{rules_allow, Artifact, Library, RuleContext};
use dmcl_mcpatch::VersionJsonPatch;
use dmcl_task::{task_fn, Handle, StepId, TaskContext, TaskGraphBuilder};
use zip::write::{SimpleFileOptions, ZipWriter};
use zip::CompressionMethod;

use crate::archive::open_archive;
use crate::io::write_safe;
use crate::options::InstallOptions;

/// patch 条目的版本，与补丁 release 的 tag 对齐。
///
/// 补丁内容变化时递增：`update_loaders_task` 据此判断要不要重新生成产物。
pub use dmcl_lwjgl2_ime_fix::VERSION as PATCH_VERSION;

/// 类 jar 的坐标前缀。
const CLASS_LIBRARY: &str = "org.lwjgl.lwjgl:lwjgl";
/// natives jar 的坐标前缀。
const PLATFORM_LIBRARY: &str = "org.lwjgl.lwjgl:lwjgl-platform";
/// Linux 与 Windows 的 natives 分类器。
const LINUX_NATIVES: &str = "natives-linux";
const WINDOWS_NATIVES: &str = "natives-windows";
/// natives jar 里要改的原生库。
const NATIVE_LIBRARIES: [&str; 2] = ["liblwjgl.so", "liblwjgl64.so"];
/// `XSetLocaleModifiers` 的硬编码参数。
const IME_MARKER: &[u8] = b"@im=none\0";

/// 目标版本里的 LWJGL 是否属于受支持的版本线。
///
/// 只看非 macOS 的条目：1.8 起 macOS 另用 `2.9.2-nightly-*`（Cocoa 的另一条输入路径），
/// 本补丁不处理它。
pub fn is_supported(libraries: &[Library]) -> bool {
    find_patch(libraries).is_ok()
}

/// 找到目标版本用的类补丁，以及要替换的两个官方库条目。
fn find_patch(libraries: &[Library]) -> Result<(&'static Patch, &Library, &Library)> {
    let ctx = non_macos_context();
    let class = libraries
        .iter()
        .find(|library| {
            has_coordinate(&library.name, CLASS_LIBRARY) && rules_allow(&library.rules, &ctx)
        })
        .ok_or_else(|| {
            anyhow!("目标版本没有 org.lwjgl.lwjgl:lwjgl（1.13 起改用 LWJGL 3，中文输入补丁不适用）")
        })?;
    let version = lib_name_get_version(&class.name);
    let patch = dmcl_lwjgl2_ime_fix::patch(&version).ok_or_else(|| {
        anyhow!(
            "中文输入补丁不支持 LWJGL {version}（只支持 {}）",
            dmcl_lwjgl2_ime_fix::patches()
                .iter()
                .map(|patch| patch.target)
                .collect::<Vec<_>>()
                .join(" / ")
        )
    })?;
    let platform = libraries
        .iter()
        .find(|library| {
            library.name == format!("{PLATFORM_LIBRARY}:{version}")
                && rules_allow(&library.rules, &ctx)
        })
        .ok_or_else(|| anyhow!("目标版本没有 org.lwjgl.lwjgl:lwjgl-platform:{version}"))?;
    Ok((patch, class, platform))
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

/// 目标版本的补丁与三个官方文件的下载计划。
#[derive(Debug, Clone)]
struct Target {
    patch: &'static Patch,
    class_library: Library,
    platform_library: Library,
    class_file: PlannedFile,
    linux_natives_file: PlannedFile,
    windows_natives_file: PlannedFile,
}

/// 解析目标版本，算出三个官方文件的下载计划。
fn resolve_target(reference: &VersionRef, libraries: &[Library]) -> Result<Target> {
    let (patch, class_library, platform_library) = find_patch(libraries)?;
    let class_artifact = class_library
        .downloads
        .as_ref()
        .and_then(|downloads| downloads.artifact.as_ref())
        .with_context(|| format!("{} 没有官方 jar 的下载信息", class_library.name))?;
    let linux_artifact = native_artifact(platform_library, LINUX_NATIVES)?;
    let windows_artifact = native_artifact(platform_library, WINDOWS_NATIVES)?;

    let root = libraries_dir(&reference.root);
    let class_file = official_file(
        &root,
        &class_library.name,
        class_artifact,
        base_name(lib_name_to_path(&class_library.name)),
    )?;
    let linux_natives_file = official_file(
        &root,
        &platform_library.name,
        linux_artifact,
        base_name(lib_name_to_path(&format!(
            "{}:{LINUX_NATIVES}",
            platform_library.name
        ))),
    )?;
    let windows_natives_file = official_file(
        &root,
        &platform_library.name,
        windows_artifact,
        base_name(lib_name_to_path(&format!(
            "{}:{WINDOWS_NATIVES}",
            platform_library.name
        ))),
    )?;
    Ok(Target {
        patch,
        class_library: class_library.clone(),
        platform_library: platform_library.clone(),
        class_file,
        linux_natives_file,
        windows_natives_file,
    })
}

/// 从官方 natives 库条目里取某个分类器的下载信息。
fn native_artifact<'a>(library: &'a Library, classifier: &str) -> Result<&'a Artifact> {
    library
        .downloads
        .as_ref()
        .and_then(|downloads| downloads.classifiers.as_ref())
        .and_then(|classifiers| classifiers.get(classifier))
        .with_context(|| {
            format!(
                "{} 没有 {classifier} 分类器，无法生成补丁后的 natives",
                library.name
            )
        })
}

/// 往安装图里追加中文输入补丁：解析后三条分支并行，最后合成 patch。
pub(crate) fn add_lwjgl2_ime_fix_install(
    builder: &mut TaskGraphBuilder,
    step: StepId,
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
    version: Handle<ResolvedVersion>,
) -> Handle<VersionJsonPatch> {
    let target = builder.add(
        step,
        "解析 LWJGL 版本",
        version,
        task_fn(|version: Arc<ResolvedVersion>, _ctx| async move {
            resolve_target(&version.reference, &version.json.libraries)
        }),
    );

    let class_file = builder.add(
        step,
        "下载官方 LWJGL jar",
        target.clone(),
        task_fn({
            let options = options.clone();
            let downloads = downloads.clone();
            move |target: Arc<Target>, ctx: TaskContext| {
                let options = options.clone();
                let downloads = downloads.clone();
                async move {
                    download_official(&options, &downloads, target.class_file.clone(), &ctx).await
                }
            }
        }),
    );

    let generated_libraries = libraries_dir(&options.root_path);
    let linux_natives_file = builder.add(
        step,
        "下载官方 natives-linux jar",
        target.clone(),
        task_fn({
            let options = options.clone();
            let downloads = downloads.clone();
            move |target: Arc<Target>, ctx: TaskContext| {
                let options = options.clone();
                let downloads = downloads.clone();
                async move {
                    download_official(
                        &options,
                        &downloads,
                        target.linux_natives_file.clone(),
                        &ctx,
                    )
                    .await
                }
            }
        }),
    );
    let windows_natives_file = builder.add(
        step,
        "下载官方 natives-windows jar",
        target.clone(),
        task_fn(move |target: Arc<Target>, ctx: TaskContext| {
            let options = options.clone();
            let downloads = downloads.clone();
            async move {
                download_official(
                    &options,
                    &downloads,
                    target.windows_natives_file.clone(),
                    &ctx,
                )
                .await
            }
        }),
    );

    let class_patch = builder.add(
        step,
        "生成类补丁 jar",
        (target.clone(), class_file),
        task_fn({
            let generated_libraries = generated_libraries.clone();
            move |(target, path): (Arc<Target>, Arc<PathBuf>), _ctx| {
                let generated_libraries = generated_libraries.clone();
                async move { generate_class(&target, &path, &generated_libraries).await }
            }
        }),
    );
    let linux_patch = builder.add(
        step,
        "生成 Linux natives jar",
        (target.clone(), linux_natives_file),
        task_fn({
            let generated_libraries = generated_libraries.clone();
            move |(target, path): (Arc<Target>, Arc<PathBuf>), _ctx| {
                let generated_libraries = generated_libraries.clone();
                async move { generate_linux_natives(&target, &path, &generated_libraries).await }
            }
        }),
    );
    let windows_patch = builder.add(
        step,
        "生成 Windows natives jar",
        (target.clone(), windows_natives_file),
        task_fn(move |(target, path): (Arc<Target>, Arc<PathBuf>), _ctx| {
            let generated_libraries = generated_libraries.clone();
            async move { generate_windows_natives(&target, &path, &generated_libraries).await }
        }),
    );

    builder.add(
        step,
        "生成 patch",
        (target, class_patch, linux_patch, windows_patch),
        task_fn(
            |(target, class, linux, windows): (
                Arc<Target>,
                Arc<Artifact>,
                Arc<Artifact>,
                Arc<Artifact>,
            ),
             ctx: TaskContext| async move {
                let patch = assemble_patch(
                    &target,
                    (*class).clone(),
                    (*linux).clone(),
                    (*windows).clone(),
                );
                ctx.log(format!("已生成中文输入补丁 {}", patch.version));
                Ok(patch)
            },
        ),
    )
}

/// 顺序执行各步骤并返回要应用的 patch；任务图会把三条分支并行化。
pub async fn install_lwjgl2_ime_fix(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    version: &ResolvedVersion,
    ctx: &TaskContext,
) -> Result<VersionJsonPatch> {
    let target = resolve_target(&version.reference, &version.json.libraries)?;
    ctx.log(format!("用 LWJGL {} 生成中文输入补丁", target.patch.target));
    let class_path = download_official(options, downloads, target.class_file.clone(), ctx).await?;
    let linux_path =
        download_official(options, downloads, target.linux_natives_file.clone(), ctx).await?;
    let windows_path =
        download_official(options, downloads, target.windows_natives_file.clone(), ctx).await?;
    let libraries = libraries_dir(&version.reference.root);
    let class = generate_class(&target, &class_path, &libraries).await?;
    let linux = generate_linux_natives(&target, &linux_path, &libraries).await?;
    let windows = generate_windows_natives(&target, &windows_path, &libraries).await?;
    ctx.log("补丁文件已写入 libraries/org/lwjgl/lwjgl");
    Ok(assemble_patch(&target, class, linux, windows))
}

/// 下载一个官方文件；本地已有且校验一致时直接复用。
async fn download_official(
    options: &InstallOptions,
    downloads: &Arc<DownloadContext>,
    file: PlannedFile,
    ctx: &TaskContext,
) -> Result<PathBuf> {
    let path = file.save_to.clone();
    download_planned(
        &options.game,
        downloads,
        "中文输入补丁的官方文件",
        vec![file],
        ctx,
    )
    .await?;
    Ok(path)
}

/// 用官方类 jar 与嵌入的补丁 jar 生成补丁后的类 jar，写入共享的 `libraries/`。
async fn generate_class(target: &Target, official: &Path, libraries: &Path) -> Result<Artifact> {
    let lwjgl = target.patch.target;
    let bytes = tokio::fs::read(official)
        .await
        .with_context(|| format!("无法读取 {}", official.display()))?;
    let patched = overwrite_entries(&bytes, target.patch.bytes)
        .with_context(|| format!("无法生成 lwjgl-{lwjgl}-ime-fix.jar"))?;
    let path = lib_name_to_path(&patched_name(&target.class_library.name));
    write_safe(&libraries.join(&path), &patched).await?;
    Ok(generated_artifact(path, &patched))
}

/// 用官方 Linux natives jar 生成抹掉 `@im=none` 的副本。
async fn generate_linux_natives(
    target: &Target,
    official: &Path,
    libraries: &Path,
) -> Result<Artifact> {
    let lwjgl = target.patch.target;
    let bytes = tokio::fs::read(official)
        .await
        .with_context(|| format!("无法读取 {}", official.display()))?;
    let patched = patch_natives(&bytes)
        .with_context(|| format!("无法生成中文输入补丁的 Linux natives jar（{lwjgl}）"))?;
    let name = patched_name(&target.platform_library.name);
    let path = lib_name_to_path(&format!("{name}:{LINUX_NATIVES}"));
    write_safe(&libraries.join(&path), &patched).await?;
    Ok(generated_artifact(path, &patched))
}

/// 用官方 Windows natives jar 追加两个辅助 DLL。
async fn generate_windows_natives(
    target: &Target,
    official: &Path,
    libraries: &Path,
) -> Result<Artifact> {
    let lwjgl = target.patch.target;
    let bytes = tokio::fs::read(official)
        .await
        .with_context(|| format!("无法读取 {}", official.display()))?;
    let helpers: Vec<_> = dmcl_lwjgl2_ime_fix::helpers()
        .iter()
        .map(|helper| (helper.entry.artifact.as_str(), helper.bytes))
        .collect();
    let patched = append_helpers(&bytes, &helpers)
        .with_context(|| format!("无法生成中文输入补丁的 Windows natives jar（{lwjgl}）"))?;
    let name = patched_name(&target.platform_library.name);
    let path = lib_name_to_path(&format!("{name}:{WINDOWS_NATIVES}"));
    write_safe(&libraries.join(&path), &patched).await?;
    Ok(generated_artifact(path, &patched))
}

/// 补丁库的版本串：在上游版本后追加补丁版本与 `-ime-fix`。
///
/// `-ime-fix` 必须在最末：写成 `…-ime-fix-0.0.3` 会被 version-compare 当成预发布，
/// 反而低于上游版本，与官方库合并时补丁条目就被丢掉。
fn patched_name(name: &str) -> String {
    format!("{name}-{PATCH_VERSION}-ime-fix")
}

/// 把三个产物合成要应用的 patch：坐标与 rules 照抄官方条目。
fn assemble_patch(
    target: &Target,
    class: Artifact,
    linux: Artifact,
    windows: Artifact,
) -> VersionJsonPatch {
    let mut class_patch = target.class_library.clone();
    class_patch.name = patched_name(&class_patch.name);
    let class_downloads = class_patch.downloads.get_or_insert_with(Default::default);
    class_downloads.artifact = Some(class);

    let mut platform_patch = target.platform_library.clone();
    platform_patch.name = patched_name(&platform_patch.name);
    let classifiers = platform_patch
        .downloads
        .get_or_insert_with(Default::default)
        .classifiers
        .get_or_insert_with(Default::default);
    classifiers.insert(LINUX_NATIVES.to_string(), linux);
    classifiers.insert(WINDOWS_NATIVES.to_string(), windows);

    VersionJsonPatch {
        name: "lwjgl2-ime-fix".to_string(),
        version: PATCH_VERSION.to_string(),
        libraries: vec![class_patch, platform_patch],
        tweakers: Vec::new(),
        main_class: None,
        kind: None,
        release_time: None,
        arguments: None,
        extra: JsonMap::new(),
    }
}

/// 官方文件的下载计划：地址、本地路径、校验值都来自版本 JSON。
fn official_file(
    libraries: &Path,
    coordinate: &str,
    artifact: &Artifact,
    name: String,
) -> Result<PlannedFile> {
    let url = artifact
        .url
        .clone()
        .filter(|url| !url.trim().is_empty())
        .with_context(|| format!("{coordinate} 没有下载地址，无法生成补丁文件"))?;
    let relative = artifact
        .path
        .clone()
        .unwrap_or_else(|| lib_name_to_path(coordinate));
    Ok(PlannedFile {
        url: Some(url),
        save_to: libraries.join(relative),
        checksum: artifact.sha1.clone().map(Checksum::sha1),
        size: artifact.size,
        name,
    })
}

/// 生成的产物按 Maven 坐标寻址，返回没有下载地址、校验值现算的 artifact。
fn generated_artifact(path: String, data: &[u8]) -> Artifact {
    Artifact {
        url: None,
        sha1: Some(hash_bytes(HashAlgorithm::Sha1, data)),
        path: Some(path),
        size: Some(data.len() as u64),
        extra: JsonMap::new(),
    }
}

/// 把补丁 jar 里的同名条目覆盖进官方 jar 的副本。
///
/// 条目顺序、时间戳、压缩方式沿用官方 jar，只换内容；补丁 jar 的 `META-INF/` 不参与，
/// manifest 保持官方原样。补丁里有、官方没有的条目追加到末尾。
fn overwrite_entries(official: &[u8], patch: &[u8]) -> Result<Vec<u8>> {
    let mut patch_archive = open_archive(patch.to_vec())?;
    let mut replacements = BTreeMap::new();
    for index in 0..patch_archive.len() {
        let mut entry = patch_archive.by_index(index)?;
        let name = entry.name()?.to_string();
        if name.starts_with("META-INF/") {
            continue;
        }
        let mut data = Vec::new();
        entry.read_to_end(&mut data)?;
        replacements.insert(name, data);
    }

    let mut source = open_archive(official.to_vec())?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let mut replaced = 0;
    for index in 0..source.len() {
        let file = source.by_index_raw(index)?;
        let name = file.name()?.to_string();
        match replacements.remove(&name) {
            None => writer.raw_copy_file(file)?,
            Some(data) => {
                let options = entry_options(&file);
                writer.start_file(name, options)?;
                writer.write_all(&data)?;
                replaced += 1;
            }
        }
    }
    for (name, data) in replacements {
        writer.start_file(
            name,
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o644),
        )?;
        writer.write_all(&data)?;
    }

    if replaced == 0 {
        bail!("补丁 jar 与官方 LWJGL jar 没有同名条目，检查 LWJGL 版本");
    }
    Ok(writer.finish()?.into_inner())
}

/// 把 natives jar 里 `liblwjgl*.so` 的 `@im=none` 参数抹成空串。
fn patch_natives(official: &[u8]) -> Result<Vec<u8>> {
    let mut source = open_archive(official.to_vec())?;
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    let mut patched = 0;
    for index in 0..source.len() {
        let (name, options) = {
            let file = source.by_index_raw(index)?;
            (file.name()?.to_string(), entry_options(&file))
        };
        if !NATIVE_LIBRARIES.contains(&name.as_str()) {
            writer.raw_copy_file(source.by_index_raw(index)?)?;
            continue;
        }
        let mut data = Vec::new();
        source.by_index(index)?.read_to_end(&mut data)?;
        let data = clear_ime_marker(&data, &name)?;
        writer.start_file(name, options)?;
        writer.write_all(&data)?;
        patched += 1;
    }

    if patched != NATIVE_LIBRARIES.len() {
        bail!("natives jar 里没有全部 {NATIVE_LIBRARIES:?}，结构不符");
    }
    Ok(writer.finish()?.into_inner())
}

/// 把辅助 DLL 追加进官方 Windows natives jar 的副本。
///
/// 已有条目原样保留（含注释），新条目按文件名排序写入，时间戳固定为 1980 年，
/// 保证生成结果可复现。
fn append_helpers(official: &[u8], helpers: &[(&str, &[u8])]) -> Result<Vec<u8>> {
    let mut helpers = helpers.to_vec();
    helpers.sort_by_key(|(name, _)| *name);

    let mut source = open_archive(official.to_vec())?;
    let comment = source.comment().to_vec();
    let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
    for index in 0..source.len() {
        writer.raw_copy_file(source.by_index_raw(index)?)?;
    }
    for (name, data) in helpers {
        writer.start_file(
            name,
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .unix_permissions(0o644),
        )?;
        writer.write_all(data)?;
    }
    writer.set_raw_comment(comment.into())?;
    Ok(writer.finish()?.into_inner())
}

/// 单个原生库里的标记必须恰好出现一次；抹成同长度的 0 等价于空串
/// （`XSetLocaleModifiers("")` 会走默认修饰符）。
fn clear_ime_marker(data: &[u8], name: &str) -> Result<Vec<u8>> {
    let mut positions = data
        .windows(IME_MARKER.len())
        .enumerate()
        .filter(|(_, window)| *window == IME_MARKER)
        .map(|(offset, _)| offset);
    let Some(offset) = positions.next() else {
        bail!("{name} 里没有 @im=none");
    };
    if positions.next().is_some() {
        bail!("{name} 里 @im=none 出现不止一次");
    }
    let mut patched = data.to_vec();
    patched[offset..offset + IME_MARKER.len()].fill(0);
    Ok(patched)
}

/// 改写条目时沿用原条目的压缩方式、时间与权限。
fn entry_options<R: Read + ?Sized>(file: &zip::read::ZipFile<'_, R>) -> SimpleFileOptions {
    let options = SimpleFileOptions::default()
        .compression_method(file.compression())
        .unix_permissions(file.unix_mode().unwrap_or(0o644));
    match file.last_modified() {
        Some(time) => options.last_modified_time(time),
        None => options,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::json::JsonMap;

    fn zip_of(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = ZipWriter::new(Cursor::new(Vec::new()));
        for (name, data) in entries {
            let options =
                SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            writer.start_file(*name, options).unwrap();
            writer.write_all(data).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn content(jar: &[u8], name: &str) -> Vec<u8> {
        let mut archive = open_archive(jar.to_vec()).unwrap();
        let mut data = Vec::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_end(&mut data)
            .unwrap();
        data
    }

    #[test]
    fn patch_entries_overwrite_official_classes_and_keep_the_manifest() {
        let official = zip_of(&[
            ("META-INF/MANIFEST.MF", b"Sealed: true\n"),
            ("org/lwjgl/input/Keyboard.class", b"old"),
            ("org/lwjgl/opengl/Display.class", b"keep"),
        ]);
        let patch = zip_of(&[
            ("META-INF/MANIFEST.MF", b"other\n"),
            ("org/lwjgl/input/Keyboard.class", b"new"),
            ("org/lwjgl/input/Extra.class", b"extra"),
        ]);

        let packed = overwrite_entries(&official, &patch).unwrap();
        assert_eq!(content(&packed, "META-INF/MANIFEST.MF"), b"Sealed: true\n");
        assert_eq!(content(&packed, "org/lwjgl/input/Keyboard.class"), b"new");
        assert_eq!(content(&packed, "org/lwjgl/opengl/Display.class"), b"keep");
        assert_eq!(content(&packed, "org/lwjgl/input/Extra.class"), b"extra");
    }

    #[test]
    fn a_patch_without_matching_entries_is_rejected() {
        let official = zip_of(&[("a.class", b"old")]);
        let patch = zip_of(&[("b.class", b"new")]);
        let err = overwrite_entries(&official, &patch).unwrap_err();
        assert!(err.to_string().contains("没有同名条目"), "{err}");
    }

    #[test]
    fn natives_markers_are_cleared_in_place() {
        // 两个原生库缺一不可，缺了按结构不符报错。
        let one = zip_of(&[("liblwjgl.so", b"prefix @im=none\0 suffix")]);
        assert!(patch_natives(&one).is_err());

        let both = zip_of(&[
            ("liblwjgl.so", b"prefix @im=none\0 suffix"),
            ("liblwjgl64.so", b"@im=none\0"),
            ("readme", b"@im=none\0"),
        ]);
        let patched = patch_natives(&both).unwrap();
        assert_eq!(
            content(&patched, "liblwjgl.so"),
            b"prefix \0\0\0\0\0\0\0\0\0 suffix"
        );
        // 只改两个原生库。
        assert_eq!(content(&patched, "readme"), b"@im=none\0");
    }

    #[test]
    fn windows_helpers_are_appended_and_existing_entries_kept() {
        let official = zip_of(&[("lwjgl.dll", b"official"), ("liblwjgl.so", b"linux")]);
        let packed = append_helpers(
            &official,
            &[
                ("lwjgl2_ime_fix64.dll", b"x64"),
                ("lwjgl2_ime_fix.dll", b"x86"),
            ],
        )
        .unwrap();
        assert_eq!(content(&packed, "lwjgl.dll"), b"official");
        assert_eq!(content(&packed, "liblwjgl.so"), b"linux");
        assert_eq!(content(&packed, "lwjgl2_ime_fix.dll"), b"x86");
        assert_eq!(content(&packed, "lwjgl2_ime_fix64.dll"), b"x64");

        let mut archive = open_archive(packed).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        assert_eq!(
            names,
            [
                "lwjgl.dll",
                "liblwjgl.so",
                "lwjgl2_ime_fix.dll",
                "lwjgl2_ime_fix64.dll"
            ]
        );
    }

    #[test]
    fn a_marker_appearing_twice_is_rejected() {
        let data = b"@im=none\0 and @im=none\0";
        let err = clear_ime_marker(data, "liblwjgl.so").unwrap_err();
        assert!(err.to_string().contains("不止一次"), "{err}");
    }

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
        let (patch, class, platform) = find_patch(&libraries).unwrap();
        assert_eq!(patch.target, "2.9.4-nightly-20150209");
        assert_eq!(class.name, "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209");
        assert_eq!(
            platform.name,
            "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209"
        );
        assert!(is_supported(&libraries));
    }

    #[test]
    fn unsupported_lines_and_missing_libraries_are_rejected() {
        let lwjgl3 = vec![library("org.lwjgl:lwjgl:3.3.1", None)];
        let err = find_patch(&lwjgl3).unwrap_err();
        assert!(err.to_string().contains("LWJGL 3"), "{err}");

        let old = vec![
            library("org.lwjgl.lwjgl:lwjgl:2.9.0", None),
            library("org.lwjgl.lwjgl:lwjgl-platform:2.9.0", None),
        ];
        let err = find_patch(&old).unwrap_err();
        assert!(err.to_string().contains("不支持 LWJGL 2.9.0"), "{err}");
        assert!(!is_supported(&old));
    }

    #[test]
    fn patch_library_names_put_ime_fix_last() {
        assert_eq!(
            patched_name("org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"),
            format!("org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209-{PATCH_VERSION}-ime-fix")
        );
    }

    #[test]
    fn generated_artifacts_keep_the_given_path_and_hash_the_bytes() {
        let path = "org/lwjgl/lwjgl/lwjgl/1/x.jar".to_string();
        let artifact = generated_artifact(path.clone(), b"data");
        assert!(artifact.url.is_none());
        assert_eq!(artifact.path.as_deref(), Some(path.as_str()));
        assert_eq!(artifact.size, Some(4));
        assert_eq!(
            artifact.sha1.as_deref(),
            Some(hash_bytes(HashAlgorithm::Sha1, b"data").as_str())
        );
        assert_eq!(artifact.extra, JsonMap::new());
    }
}
