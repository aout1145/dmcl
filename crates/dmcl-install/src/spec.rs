//! 安装计划（"装哪个版本、带哪些加载器"）与两个顶层任务链。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_download::DownloadContext;
use dmcl_game::{
    download_planned, ensure_assets, ensure_client_jar, ensure_libraries, plan_native_jars,
    resolve_version, ResolvedVersion, VersionRef,
};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mcmeta::os::{Arch, Os};
use dmcl_mcpatch::{VersionJson, VersionJsonPatch};
use dmcl_mirror::MirrorSet;
use dmcl_task::{task_fn, Task, TaskContext, TaskGraph, TaskGraphBuilder};
use sanitize_filename::{is_sanitized_with_options, OptionsForCheck};

use crate::io::write_json_safe;
use crate::loader::fabric::add_fabric_install;
use crate::loader::forge::add_forge_install;
use crate::loader::lwjgl2_ime_fix::{add_lwjgl2_ime_fix_install, PATCH_VERSION as IME_FIX_VERSION};
use crate::loader::neoforge::add_neoforge_install;
use crate::loader::optifine::add_optifine_install;
use crate::options::InstallOptions;
use crate::vanilla::download_vanilla;

/// 一种模组加载器、叠加在原版 / Forge 上的 OptiFine，或 LWJGL 输入法修复。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderKind {
    Fabric,
    Forge,
    NeoForge,
    OptiFine,
    /// LWJGL 2.9.x 的中文输入补丁（界面名）；不是加载器，也不参与互斥。
    Lwjgl2ImeFix,
}

impl LoaderKind {
    /// 加载器的稳定短名。
    pub fn as_str(self) -> &'static str {
        match self {
            LoaderKind::Fabric => "fabric",
            LoaderKind::Forge => "forge",
            LoaderKind::NeoForge => "neoforge",
            LoaderKind::OptiFine => "optifine",
            LoaderKind::Lwjgl2ImeFix => "lwjgl2-ime-fix",
        }
    }

    /// 显示用的名字。
    pub fn display_name(self) -> &'static str {
        match self {
            LoaderKind::Fabric => "Fabric",
            LoaderKind::Forge => "Forge",
            LoaderKind::NeoForge => "NeoForge",
            LoaderKind::OptiFine => "OptiFine",
            LoaderKind::Lwjgl2ImeFix => "中文输入补丁",
        }
    }

    /// 冲突组：共享任意一组的加载器不能同时安装。
    ///
    /// Forge / Fabric / NeoForge 同属 `"loader"`；Fabric / NeoForge 又与 OptiFine 同属
    /// `"optifine"`。因此 Forge 可以和 OptiFine 叠加，而 Fabric / NeoForge 与其它加载器冲突。
    /// 中文输入补丁只换 LWJGL，不和任何加载器冲突。
    pub fn conflict_groups(self) -> &'static [&'static str] {
        match self {
            LoaderKind::Forge => &["loader"],
            LoaderKind::Fabric | LoaderKind::NeoForge => &["loader", "optifine"],
            LoaderKind::OptiFine => &["optifine"],
            LoaderKind::Lwjgl2ImeFix => &[],
        }
    }

    /// 两个加载器是否不能同时安装。
    pub fn conflicts_with(self, other: Self) -> bool {
        self.conflict_groups()
            .iter()
            .any(|group| other.conflict_groups().contains(group))
    }

    /// patch 的 `name` 字段 → 加载器；不是已知加载器时返回 `None`。
    pub fn from_patch_name(name: &str) -> Option<Self> {
        Some(match name.to_ascii_lowercase().as_str() {
            "fabric" => LoaderKind::Fabric,
            "forge" => LoaderKind::Forge,
            "neoforge" => LoaderKind::NeoForge,
            "optifine" => LoaderKind::OptiFine,
            "lwjgl2-ime-fix" => LoaderKind::Lwjgl2ImeFix,
            _ => return None,
        })
    }
}

impl std::fmt::Display for LoaderKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// 一个加载器安装请求。
#[derive(Debug, Clone)]
pub struct LoaderRequest {
    pub kind: LoaderKind,
    /// 要安装的加载器版本（调用者负责确定具体版本，`dmcl-install` 不查最新）。
    pub version: String,
}

/// 一次安装的完整计划。
#[derive(Debug, Clone)]
pub struct InstallSpec {
    /// 要装的 Minecraft 版本号（版本列表里的 id）。
    pub version_id: String,
    /// 本地目录名（`versions/<version_name>`），通常与 `version_id` 相同。
    pub version_name: String,
    /// 额外要装的加载器，按顺序执行。
    pub loaders: Vec<LoaderRequest>,
}

impl InstallSpec {
    pub fn new(version_id: impl Into<String>, version_name: impl Into<String>) -> Self {
        Self {
            version_id: version_id.into(),
            version_name: version_name.into(),
            loaders: Vec::new(),
        }
    }

    /// 追加一个加载器请求。
    pub fn with_loader(mut self, kind: LoaderKind, version: impl Into<String>) -> Self {
        self.loaders.push(LoaderRequest {
            kind,
            version: version.into(),
        });
        self
    }

    pub fn with_fabric(self, version: impl Into<String>) -> Self {
        self.with_loader(LoaderKind::Fabric, version)
    }

    pub fn with_forge(self, version: impl Into<String>) -> Self {
        self.with_loader(LoaderKind::Forge, version)
    }

    pub fn with_neoforge(self, version: impl Into<String>) -> Self {
        self.with_loader(LoaderKind::NeoForge, version)
    }

    pub fn with_optifine(self, version: impl Into<String>) -> Self {
        self.with_loader(LoaderKind::OptiFine, version)
    }

    /// 加上中文输入补丁；版本由目标版本里的 LWJGL 决定，安装请求里只带补丁版本。
    pub fn with_inputfix(self) -> Self {
        self.with_loader(LoaderKind::Lwjgl2ImeFix, IME_FIX_VERSION)
    }
}

/// 默认的本地版本目录名：`mcversion-[loadername[-loaderversion]]*n`。
///
/// 加载器版本未知（`None`）时只写加载器名（`1.20.1-forge`），不硬凑版本号。
/// 中文输入补丁不改变版本身份，不写进名字。
pub fn default_version_name(mc_version: &str, loaders: &[(LoaderKind, Option<&str>)]) -> String {
    let mut name = mc_version.to_string();
    for (kind, version) in loaders {
        if *kind == LoaderKind::Lwjgl2ImeFix {
            continue;
        }
        name.push('-');
        name.push_str(kind.as_str());
        if let Some(version) = version {
            name.push('-');
            name.push_str(version);
        }
    }
    name
}

/// 版本目录名的最大字节数，与 `sanitize-filename` 的截断长度一致。
const NAME_MAX_BYTES: usize = 255;

/// 校验本地版本目录名（`versions/<version_name>`）。
///
/// 统一按 Windows 规则检查：除了非法字符与控制字符，还拒绝 Windows 保留设备名和
/// 结尾的点 / 空格，避免同名实例在不同平台上落到不同目录或无法创建。
pub fn validate_version_name(name: &str) -> Result<()> {
    if name.trim().is_empty() {
        anyhow::bail!("实例名称不能为空");
    }
    let options = OptionsForCheck {
        windows: true,
        truncate: true,
    };
    if !is_sanitized_with_options(name, options) {
        anyhow::bail!("{}", name_problem(name));
    }
    Ok(())
}

/// 名称被拒绝的原因，检查项与 [`is_sanitized_with_options`] 一一对应。
fn name_problem(name: &str) -> String {
    const ILLEGAL: &[char] = &['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
    if let Some(ch) = name.chars().find(|ch| ILLEGAL.contains(ch)) {
        return format!("实例名称不能包含字符「{ch}」");
    }
    if name
        .chars()
        .any(|ch| matches!(ch, '\u{0}'..='\u{1f}' | '\u{80}'..='\u{9f}'))
    {
        return "实例名称不能包含控制字符".to_string();
    }
    if name.chars().all(|ch| ch == '.') {
        return "实例名称不能只由「.」组成".to_string();
    }
    if name.len() > NAME_MAX_BYTES {
        return format!("实例名称过长（不能超过 {NAME_MAX_BYTES} 字节）");
    }
    if is_windows_reserved_name(name) {
        return format!("实例名称「{name}」是 Windows 保留名称");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return "实例名称不能以点或空格结尾".to_string();
    }
    "实例名称不合法".to_string()
}

/// 是否与 Windows 设备名同名：不区分大小写，扩展名不影响判断。
fn is_windows_reserved_name(name: &str) -> bool {
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(stem.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(
            stem.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

/// 一次安装的产出。
#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub version: VersionRef,
}

/// 占用版本目录：已存在就直接报错，不存在则创建它。
///
/// 删除动作在**这一步成功之后**才通过 `on_rollback` 登记；因此版本已存在时回滚不会
/// 生效，也就不会误删用户已有的版本。
fn create_version_dir(
    root_path: PathBuf,
    version_name: String,
) -> impl Task<(), VersionRef> + 'static {
    task_fn(move |_: (), ctx| {
        let root_path = root_path.clone();
        let version_name = version_name.clone();
        async move {
            validate_version_name(&version_name)?;
            let dir = version_dir(&root_path, &version_name);
            if let Some(parent) = dir.parent() {
                tokio::fs::create_dir_all(parent)
                    .await
                    .with_context(|| format!("无法创建 {}", parent.display()))?;
            }
            match tokio::fs::create_dir(&dir).await {
                Ok(()) => {
                    let cleanup_root = root_path.clone();
                    let cleanup_name = version_name.clone();
                    ctx.on_rollback(move |ctx| {
                        let root_path = cleanup_root.clone();
                        let version_name = cleanup_name.clone();
                        async move { remove_version_dir(&root_path, &version_name, &ctx).await }
                    });
                    Ok(VersionRef::new(root_path, version_name))
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    anyhow::bail!("版本「{version_name}」已存在：{}", dir.display())
                }
                Err(err) => Err(err).with_context(|| format!("无法创建版本目录 {}", dir.display())),
            }
        }
    })
}

/// 安装中止（失败或被取消）时删除写到一半的版本目录。
///
/// 共享的 `libraries/` / `assets/` 是内容校验过的缓存，不跟着回滚；只要版本目录不在，
/// 这个版本就不会被当成已安装，下次安装会重新补齐。
async fn remove_version_dir(root_path: &std::path::Path, version_name: &str, ctx: &TaskContext) {
    let path = version_dir(root_path, version_name);
    match tokio::fs::remove_dir_all(&path).await {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            ctx.log(format!(
                "警告：无法删除未完成的安装 {}：{err}",
                path.display()
            ));
        }
    }
}

/// 获取原版元数据并落盘，然后读回解析好的版本。
fn vanilla_metadata_step(
    options: Arc<InstallOptions>,
    version_id: String,
) -> impl Task<Arc<VersionRef>, ResolvedVersion> + 'static {
    task_fn(move |reference: Arc<VersionRef>, ctx: TaskContext| {
        let options = options.clone();
        let version_id = version_id.clone();
        async move {
            let reference = (*reference).clone();
            ctx.log(format!("查询版本列表并保存 {}.json", reference.name));
            download_vanilla(&options, &version_id, &reference.name).await?;
            ctx.log(format!("{}.json 已写入", reference.name));
            resolve_version(&reference).await
        }
    })
}

/// 下载客户端 jar（加载器 processor 之前需要）。
pub(crate) fn download_client_jar_step(
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
) -> impl Task<Arc<ResolvedVersion>, ()> + 'static {
    task_fn(move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
        let options = options.clone();
        let downloads = downloads.clone();
        async move {
            ensure_client_jar(&version, &options.game, &downloads, &ctx).await?;
            Ok(())
        }
    })
}

/// 下载原版依赖库（加载器自己的库由各自的「安装 X」步骤负责）。
pub(crate) fn download_libraries_step(
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
) -> impl Task<Arc<ResolvedVersion>, ()> + 'static {
    task_fn(move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
        let options = options.clone();
        let downloads = downloads.clone();
        async move {
            ensure_libraries(&version, &options.game, &downloads, &ctx).await?;
            Ok(())
        }
    })
}

/// 下载资源索引与资源对象（只依赖原版版本 JSON）。
fn download_assets_step(
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
) -> impl Task<Arc<ResolvedVersion>, ()> + 'static {
    task_fn(move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
        let options = options.clone();
        let downloads = downloads.clone();
        async move {
            ensure_assets(&version, &options.game, &downloads, &ctx).await?;
            Ok(())
        }
    })
}

/// 下载当前平台需要的 natives 分类器 jar。
///
/// natives 的分类器取决于 CPU 架构；安装时按当前平台下载，启动时再按所选 Java 的架构
/// 解压。这样即使启动配置不补全文件，安装完也能直接启动。
fn download_natives_step(
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
) -> impl Task<Arc<ResolvedVersion>, ()> + 'static {
    task_fn(move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
        let options = options.clone();
        let downloads = downloads.clone();
        async move {
            let arch = Arch::current().context("无法确定当前 CPU 架构，不能下载 natives")?;
            let planned = plan_native_jars(
                &version.reference,
                &version.json.libraries,
                Os::current(),
                arch,
            );
            download_planned(&options.game, &downloads, "natives", planned, &ctx).await?;
            Ok(())
        }
    })
}

/// `完成` 节点的输入：原版版本、按安装顺序排列的 patch，以及四个文件下载屏障。
type FinishInput = (
    Arc<ResolvedVersion>,
    Vec<Arc<VersionJsonPatch>>,
    Arc<()>,
    Arc<()>,
    Arc<()>,
    Arc<()>,
);

/// 收尾：把所有加载器 patch 应用到原版版本 JSON，再写盘。
///
/// 这是安装流程里唯一修改版本 JSON 的步骤；加载器只负责下载自己的库并返回 patch。
fn finish_step(
    version_name: String,
    mirrors: MirrorSet,
) -> impl Task<FinishInput, InstallOutcome> + 'static {
    task_fn(
        move |(version, patches, _client_jar, _assets, _libraries, _natives): FinishInput,
              ctx: TaskContext| {
            let version_name = version_name.clone();
            let mirrors = mirrors.clone();
            async move {
                let patches: Vec<VersionJsonPatch> =
                    patches.iter().map(|patch| (**patch).clone()).collect();
                let mut document = VersionJson {
                    version: version.json.clone(),
                    patches: Vec::new(),
                };
                document.apply_patches(&patches)?;
                finish_version_json(&mut document, &version_name, &mirrors);
                write_json_safe(&version.reference.json_path(), &document).await?;
                ctx.log(format!("已写入 {version_name}.json"));

                Ok(InstallOutcome {
                    version: version.reference.clone(),
                })
            }
        },
    )
}

/// 写盘前把镜像地址解析回官方地址，并让主 jar 指向自己的版本目录。
pub(crate) fn finish_version_json(
    document: &mut VersionJson,
    version_name: &str,
    mirrors: &MirrorSet,
) {
    mirrors.resolve_official_urls(document);
    document.version.inherits_from = None;
    document.version.id = Some(version_name.to_string());
    document.version.jar = Some(version_name.to_string());
}

/// 完整的安装任务图：获取版本元数据 → 下载游戏文件 / 安装加载器 → 完成。
///
/// 显示上分为 `获取版本元数据`、`下载游戏文件`、每个加载器一个 `安装 X`，最后是
/// `完成`。原版依赖库、natives jar 只依赖原版版本 JSON，和版本 jar、资源一起下载；
/// 加载器步骤各自下载自己的库并返回 patch，不修改版本 JSON。所有 patch 在最后一步统一
/// 应用并写盘。
///
/// 客户端 jar 必须先于 Forge / NeoForge 的 processor 就位，因为 processor 要读它来
/// 生成 patched client（`{MINECRAFT_JAR}`）。
///
/// 安装是「版本级原子」的：先占用 `versions/<version_name>`，目录已存在时直接报错
/// （不会碰已有版本）；只有占用成功后才会登记回滚动作，之后任何一步失败或被取消，都会
/// 删掉本次新建的版本目录，不留下半装的版本。
pub fn install_task(options: Arc<InstallOptions>, spec: InstallSpec) -> TaskGraph<InstallOutcome> {
    // 加载器的先后顺序由调用方决定；这里不额外调整顺序或检查组合兼容性。
    let mut builder = TaskGraphBuilder::new(format!("安装 {}", spec.version_name));
    let downloads = options.game.download_context(builder.progress());

    let metadata_step = builder.step("获取版本元数据");
    let download_step = builder.step("下载游戏文件");

    let created = builder.add(
        metadata_step,
        "创建版本目录",
        (),
        create_version_dir(options.root_path.clone(), spec.version_name.clone()),
    );
    let resolved = builder.add(
        metadata_step,
        "获取版本 json",
        created.clone(),
        vanilla_metadata_step(options.clone(), spec.version_id.clone()),
    );
    let client_jar = builder.add(
        download_step,
        "下载版本 jar",
        resolved.clone(),
        download_client_jar_step(options.clone(), downloads.clone()),
    );
    let assets = builder.add(
        download_step,
        "下载资源",
        resolved.clone(),
        download_assets_step(options.clone(), downloads.clone()),
    );
    let libraries = builder.add(
        download_step,
        "下载原版依赖库",
        resolved.clone(),
        download_libraries_step(options.clone(), downloads.clone()),
    );
    let natives = builder.add(
        download_step,
        "下载 natives",
        resolved.clone(),
        download_natives_step(options.clone(), downloads.clone()),
    );

    let has_forge = spec
        .loaders
        .iter()
        .any(|request| request.kind == LoaderKind::Forge);
    let mut patches = Vec::new();
    for request in &spec.loaders {
        let step = builder.step(format!("安装 {}", request.kind.display_name()));
        let kind = request.kind;
        let loader_version = request.version.clone();
        let version_name = spec.version_name.clone();
        let mc_version = spec.version_id.clone();

        let patch = match kind {
            LoaderKind::Fabric => add_fabric_install(
                &mut builder,
                step,
                options.clone(),
                downloads.clone(),
                resolved.clone(),
                mc_version,
                loader_version,
            ),
            LoaderKind::OptiFine => add_optifine_install(
                &mut builder,
                step,
                options.clone(),
                downloads.clone(),
                resolved.clone(),
                mc_version,
                loader_version,
                has_forge,
            ),
            LoaderKind::Forge => add_forge_install(
                &mut builder,
                step,
                options.clone(),
                downloads.clone(),
                created.clone(),
                libraries.clone(),
                client_jar.clone(),
                resolved.clone(),
                version_name,
                loader_version,
            ),
            LoaderKind::NeoForge => add_neoforge_install(
                &mut builder,
                step,
                options.clone(),
                downloads.clone(),
                created.clone(),
                libraries.clone(),
                client_jar.clone(),
                resolved.clone(),
                version_name,
                loader_version,
            ),
            LoaderKind::Lwjgl2ImeFix => add_lwjgl2_ime_fix_install(
                &mut builder,
                step,
                options.clone(),
                downloads.clone(),
                resolved.clone(),
            ),
        };
        patches.push(patch);
    }

    let finish = builder.step("完成");
    let sink = builder.add(
        finish,
        "写入版本 JSON",
        (resolved, patches, client_jar, assets, libraries, natives),
        finish_step(spec.version_name, options.game.source.mirror_set().clone()),
    );
    builder.build(sink).expect("安装图的最终节点由构造保证")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_game::GameFilesOptions;
    use dmcl_java::{JavaOption, JreAutoInstall};
    use dmcl_mcmeta::os::Arch;
    use dmcl_mcmeta::source::official_source;

    fn options(root: impl Into<PathBuf>) -> Arc<InstallOptions> {
        let root = root.into();
        let java = Arc::new(JavaOption {
            path: PathBuf::from("/nonexistent/java"),
            major: 17,
            arch: Arch::X86_64,
        });
        let jre = JreAutoInstall::new(root.join("runtime"));
        Arc::new(InstallOptions::new(
            root,
            GameFilesOptions::new(official_source()),
            java,
            jre,
        ))
    }

    #[test]
    fn loaders_in_the_same_conflict_group_are_mutually_exclusive() {
        for (a, b) in [
            (LoaderKind::Forge, LoaderKind::Fabric),
            (LoaderKind::Forge, LoaderKind::NeoForge),
            (LoaderKind::Fabric, LoaderKind::NeoForge),
            (LoaderKind::Fabric, LoaderKind::OptiFine),
            (LoaderKind::NeoForge, LoaderKind::OptiFine),
        ] {
            assert!(a.conflicts_with(b), "{a} 与 {b} 应冲突");
            assert!(b.conflicts_with(a), "{b} 与 {a} 应冲突");
        }
        assert!(!LoaderKind::Forge.conflicts_with(LoaderKind::OptiFine));
        for kind in [
            LoaderKind::Forge,
            LoaderKind::Fabric,
            LoaderKind::NeoForge,
            LoaderKind::OptiFine,
        ] {
            assert!(!kind.conflicts_with(LoaderKind::Lwjgl2ImeFix));
            assert!(!LoaderKind::Lwjgl2ImeFix.conflicts_with(kind));
        }
    }

    #[test]
    fn version_name_rejects_unsafe_names() {
        for valid in [
            "1.20.1",
            "1.20.1-forge-47.2.0",
            "我的世界",
            ".hidden",
            "a b",
        ] {
            assert!(validate_version_name(valid).is_ok(), "「{valid}」应合法");
        }
        for invalid in [
            "", "  ", ".", "..", "a/b", "a\\b", "a:b", "a*b", "a\u{0}b", "CON", "con.txt", "foo.",
            "foo ",
        ] {
            assert!(
                validate_version_name(invalid).is_err(),
                "「{invalid}」应被拒绝"
            );
        }
        assert!(validate_version_name(&"a".repeat(256)).is_err());
    }

    #[test]
    fn version_name_errors_name_the_problem() {
        for (name, expected) in [
            ("", "不能为空"),
            ("a/b", "不能包含字符「/」"),
            ("a\u{0}b", "控制字符"),
            ("...", "只由「.」组成"),
            ("CON", "Windows 保留名称"),
            ("con.txt", "Windows 保留名称"),
            ("lpt9", "Windows 保留名称"),
            ("foo.", "不能以点或空格结尾"),
            ("foo ", "不能以点或空格结尾"),
        ] {
            let err = validate_version_name(name).unwrap_err();
            assert!(
                err.to_string().contains(expected),
                "「{name}」应说明「{expected}」，实际：{err}"
            );
        }

        let err = validate_version_name(&"a".repeat(256)).unwrap_err();
        assert!(err.to_string().contains("过长"), "{err}");
    }

    #[tokio::test]
    async fn create_version_dir_rejects_an_invalid_name_before_touching_disk() {
        let root =
            std::env::temp_dir().join(format!("dmcl-install-bad-name-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&root).await;

        let mut builder = TaskGraphBuilder::new("安装 ../逃逸");
        let step = builder.step("准备");
        let created = builder.add(
            step,
            "创建版本目录",
            (),
            create_version_dir(root.clone(), "../逃逸".into()),
        );
        let err = builder
            .build(created)
            .unwrap()
            .run(|_| {})
            .await
            .unwrap_err();

        assert!(
            format!("{err:#}").contains("实例名称不能包含字符「/」"),
            "{err:#}"
        );
        assert!(!root.exists(), "非法名称不应创建任何目录");
    }

    #[test]
    fn specs_collect_loader_requests_in_order() {
        let spec = InstallSpec::new("1.20.1", "1.20.1")
            .with_fabric("0.15.0")
            .with_loader(LoaderKind::Forge, "47.2.0");
        assert_eq!(spec.loaders.len(), 2);
        assert_eq!(spec.loaders[0].kind, LoaderKind::Fabric);
        assert_eq!(spec.loaders[0].version, "0.15.0");
        assert_eq!(spec.loaders[1].version, "47.2.0");
    }

    #[tokio::test]
    async fn a_failed_install_removes_the_version_directory() {
        let root = std::env::temp_dir().join(format!("dmcl-install-abort-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&root).await;
        let dir = version_dir(&root, "1.0");

        let mut builder = TaskGraphBuilder::new("安装 1.0");
        let step = builder.step("准备");
        let created = builder.add(
            step,
            "创建版本目录",
            (),
            create_version_dir(root.clone(), "1.0".into()),
        );
        let sink = builder.add(
            step,
            "会失败的一步",
            created,
            task_fn(|_version: Arc<VersionRef>, _ctx| async move {
                Err::<(), _>(anyhow::anyhow!("故意失败"))
            }),
        );
        builder.build(sink).unwrap().run(|_| {}).await.unwrap_err();

        assert!(!dir.exists(), "失败的安装不应留下版本目录");
        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn a_successful_install_keeps_the_version_directory() {
        let root = std::env::temp_dir().join(format!("dmcl-install-ok-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&root).await;
        let dir = version_dir(&root, "1.0");

        let mut builder = TaskGraphBuilder::new("安装 1.0");
        let step = builder.step("准备");
        let created = builder.add(
            step,
            "创建版本目录",
            (),
            create_version_dir(root.clone(), "1.0".into()),
        );
        let sink = builder.add(
            step,
            "成功的一步",
            created,
            task_fn(|_version: Arc<VersionRef>, _ctx| async move { Ok(()) }),
        );
        builder.build(sink).unwrap().run(|_| {}).await.unwrap();

        assert!(dir.exists(), "成功的安装必须保留版本目录");
        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[tokio::test]
    async fn an_existing_version_is_rejected_without_deleting_it() {
        let root = std::env::temp_dir().join(format!("dmcl-install-exists-{}", std::process::id()));
        let _ = tokio::fs::remove_dir_all(&root).await;
        let dir = version_dir(&root, "1.0");
        tokio::fs::create_dir_all(&dir).await.unwrap();
        tokio::fs::write(dir.join("1.0.json"), "{}").await.unwrap();

        let options = options(root.clone());
        let err = install_task(options, InstallSpec::new("1.0", "1.0"))
            .run(|_| {})
            .await
            .unwrap_err();

        assert!(format!("{err:#}").contains("已存在"), "{err:#}");
        assert!(dir.exists(), "已存在的版本目录不能被回滚误删");
        let _ = tokio::fs::remove_dir_all(&root).await;
    }

    #[test]
    fn default_name_follows_mcversion_and_loaders() {
        assert_eq!(default_version_name("1.20.1", &[]), "1.20.1");
        assert_eq!(
            default_version_name("1.20.1", &[(LoaderKind::Forge, Some("47.2.0"))]),
            "1.20.1-forge-47.2.0"
        );
        // 没给版本的加载器只写名字
        assert_eq!(
            default_version_name("1.20.1", &[(LoaderKind::Forge, None)]),
            "1.20.1-forge"
        );
        assert_eq!(
            default_version_name(
                "1.20.1",
                &[
                    (LoaderKind::Forge, Some("47.2.0")),
                    (LoaderKind::Fabric, Some("0.15.0")),
                ]
            ),
            "1.20.1-forge-47.2.0-fabric-0.15.0"
        );
        assert_eq!(
            default_version_name("1.19", &[(LoaderKind::OptiFine, Some("HD_U_H8"))]),
            "1.19-optifine-HD_U_H8"
        );
        // 中文输入补丁不写进名字。
        assert_eq!(
            default_version_name(
                "1.8.9",
                &[
                    (LoaderKind::Forge, Some("1.8.9-11.15.1.2318")),
                    (LoaderKind::Lwjgl2ImeFix, Some(IME_FIX_VERSION)),
                ],
            ),
            "1.8.9-forge-1.8.9-11.15.1.2318"
        );
    }

    #[test]
    fn inputfix_adds_its_generation_step() {
        let graph = install_task(
            options("/tmp/.minecraft"),
            InstallSpec::new("1.8.9", "1.8.9").with_inputfix(),
        );
        let names: Vec<_> = graph.steps().iter().map(|step| step.name.clone()).collect();
        assert_eq!(
            names.iter().position(
                |name| name == &format!("安装 {}", LoaderKind::Lwjgl2ImeFix.display_name())
            ),
            names.len().checked_sub(2),
            "{names:?}"
        );
    }

    #[test]
    fn loaders_keep_the_callers_order() {
        let options = options("/tmp/.minecraft");
        let spec = InstallSpec::new("1.19", "1.19")
            .with_optifine("HD_U_H8")
            .with_forge("1.19-47.3.0");
        let steps: Vec<String> = spec
            .loaders
            .iter()
            .map(|request| format!("安装 {}", request.kind.display_name()))
            .collect();
        let graph = install_task(options, spec);
        let names: Vec<_> = graph.steps().iter().map(|step| step.name.clone()).collect();
        let positions: Vec<_> = steps
            .iter()
            .map(|step| {
                names
                    .iter()
                    .position(|name| name == step)
                    .unwrap_or_else(|| panic!("缺少步骤「{step}」：{names:?}"))
            })
            .collect();
        assert!(
            positions.windows(2).all(|pair| pair[0] < pair[1]),
            "{names:?}"
        );
        assert_eq!(names.last().map(String::as_str), Some("完成"));
        assert!(!names.iter().any(|name| name == "准备 patch 列表"));
    }
}
