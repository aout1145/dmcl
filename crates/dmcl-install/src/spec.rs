//! 安装计划（"装哪个版本、带哪些加载器"）与两个顶层任务链。

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use dmcl_download::DownloadContext;
use dmcl_game::{
    InstanceLock, ResolvedVersion, VersionRef, download_planned, ensure_assets, ensure_client_jar,
    ensure_libraries, lock_instance_task, plan_native_jars, resolve_version,
};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mcmeta::os::{Arch, Os};
use dmcl_mcpatch::{
    PatchDependencyView, PatchRequirement, VersionJsonPatch, build_version,
    check_and_order_patches, patch_history_path,
};
use dmcl_task::{Handle, StepId, Task, TaskContext, TaskGraph, TaskGraphBuilder, task_fn};
use sanitize_filename::{OptionsForCheck, is_sanitized_with_options};

use crate::io::write_json_pair_with_rollback;
use crate::loader::fabric::add_fabric_install;
use crate::loader::forge::add_forge_install;
use crate::loader::neoforge::add_neoforge_install;
use crate::loader::optifine::add_optifine_install;
use crate::options::InstallOptions;
use crate::patch::{
    BuiltinPatch, BuiltinPatchContext, InstallPatchScope, default_builtin_patches, issues_to_error,
    select_patches, validate_patch_metas,
};
use crate::vanilla::download_vanilla;

/// 一种模组加载器，或叠加在原版 / Forge 上的 OptiFine。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LoaderKind {
    Fabric,
    Forge,
    NeoForge,
    OptiFine,
}

impl LoaderKind {
    /// 加载器的稳定短名。
    pub fn as_str(self) -> &'static str {
        match self {
            LoaderKind::Fabric => "fabric",
            LoaderKind::Forge => "forge",
            LoaderKind::NeoForge => "neoforge",
            LoaderKind::OptiFine => "optifine",
        }
    }

    /// 显示用的名字。
    pub fn display_name(self) -> &'static str {
        match self {
            LoaderKind::Fabric => "Fabric",
            LoaderKind::Forge => "Forge",
            LoaderKind::NeoForge => "NeoForge",
            LoaderKind::OptiFine => "OptiFine",
        }
    }

    /// 加载器对 Minecraft 版本的适用性要求：只要求不早于加载器支持的最早发布时间；
    /// OptiFine 搭配 Forge 时还要求 Forge 补丁。
    pub fn applicability_requirements(self, has_forge: bool) -> Vec<PatchRequirement> {
        let mut requires = vec![PatchRequirement::minecraft_release(
            Some(crate::support::format_date(self.supported_since())),
            None::<&str>,
        )];
        if self == LoaderKind::OptiFine && has_forge {
            requires.push(PatchRequirement::patch("forge", None));
        }
        requires
    }

    /// 生成该加载器 patch 时写入的具体依赖：只针对这个 Minecraft 版本。
    pub fn patch_requirements(self, mc_version: &str) -> Vec<PatchRequirement> {
        vec![PatchRequirement::minecraft_equals(mc_version)]
    }

    /// 与其他加载器的冲突 id。
    ///
    /// Forge 可以和 OptiFine 叠加；Fabric / NeoForge 与其它加载器及 OptiFine 冲突。
    fn conflict_ids(self) -> &'static [&'static str] {
        match self {
            LoaderKind::Forge => &["fabric", "neoforge"],
            LoaderKind::Fabric => &["forge", "neoforge", "optifine"],
            LoaderKind::NeoForge => &["forge", "fabric", "optifine"],
            LoaderKind::OptiFine => &["fabric", "neoforge"],
        }
    }

    /// 与其他加载器的冲突声明。
    pub fn patch_conflicts(self) -> Vec<PatchRequirement> {
        self.conflict_ids()
            .iter()
            .map(|id| PatchRequirement::patch(*id, None))
            .collect()
    }

    /// 两个加载器是否不能同时安装。
    pub fn conflicts_with(self, other: Self) -> bool {
        self.conflict_ids().contains(&other.as_str())
    }

    /// patch 的 `id` 字段 → 加载器；不是已知加载器时返回 `None`。
    pub fn from_patch_id(id: &str) -> Option<Self> {
        Some(match id.to_ascii_lowercase().as_str() {
            "fabric" => LoaderKind::Fabric,
            "forge" => LoaderKind::Forge,
            "neoforge" => LoaderKind::NeoForge,
            "optifine" => LoaderKind::OptiFine,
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

/// 要启用的一个内置补丁。
#[derive(Debug, Clone, Copy)]
pub struct BuiltinPatchRequest {
    pub patch: &'static BuiltinPatch,
    /// 安装失败时是否跳过并继续安装；只用于按发布时间默认启用的内置补丁。
    pub optional: bool,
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
    /// 启用的内置补丁，按顺序追加在加载器之后应用；`optional` 决定失败时是否跳过。
    pub builtin_patches: Vec<BuiltinPatchRequest>,
}

impl InstallSpec {
    pub fn new(version_id: impl Into<String>, version_name: impl Into<String>) -> Self {
        Self {
            version_id: version_id.into(),
            version_name: version_name.into(),
            loaders: Vec::new(),
            builtin_patches: Vec::new(),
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

    /// 启用一个内置补丁；同一个补丁只加入一次，且作为必须成功的显式启用。
    pub fn with_builtin_patch(mut self, patch: &'static BuiltinPatch) -> Self {
        if let Some(existing) = self
            .builtin_patches
            .iter_mut()
            .find(|existing| existing.patch.id == patch.id)
        {
            existing.patch = patch;
            existing.optional = false;
        } else {
            self.builtin_patches.push(BuiltinPatchRequest {
                patch,
                optional: false,
            });
        }
        self
    }

    /// 按版本发布时间启用默认开启的内置补丁；安装失败时跳过而不影响安装。
    pub fn with_default_builtin_patches(mut self, release_time: &str) -> Self {
        for patch in default_builtin_patches(release_time) {
            if self
                .builtin_patches
                .iter()
                .any(|existing| existing.patch.id == patch.id)
            {
                continue;
            }
            self.builtin_patches.push(BuiltinPatchRequest {
                patch,
                optional: true,
            });
        }
        self
    }
}

/// 默认的本地版本目录名：`mcversion-[loadername[-loaderversion]]*n`。
///
/// 加载器版本未知（`None`）时只写加载器名（`1.20.1-forge`），不硬凑版本号。
pub fn default_version_name(mc_version: &str, loaders: &[(LoaderKind, Option<&str>)]) -> String {
    let mut name = mc_version.to_string();
    for (kind, version) in loaders {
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
) -> impl Task<Arc<InstanceLock>, VersionRef> + 'static {
    task_fn(move |_lock: Arc<InstanceLock>, ctx| {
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

/// `完成` 节点的输入：原版版本、加载器 patch、内置补丁产出的可选 patch、四个文件
/// 下载屏障，以及调用方追加的自定义任务屏障。
type FinishInput = (
    Arc<ResolvedVersion>,
    Vec<Arc<VersionJsonPatch>>,
    Vec<Arc<Option<VersionJsonPatch>>>,
    Arc<()>,
    Arc<()>,
    Arc<()>,
    Arc<()>,
    Vec<Arc<()>>,
);

/// 收尾：把所有加载器 patch 应用到原版版本 JSON，并写出版本 JSON 与补丁历史。
///
/// 这是安装流程里唯一写版本 JSON 与安装历史的步骤；加载器只负责下载自己的库并返回 patch。
fn finish_step() -> impl Task<FinishInput, InstallOutcome> + 'static {
    task_fn(
        move |(
            version,
            loader_patches,
            builtin_patches,
            _client_jar,
            _assets,
            _libraries,
            _natives,
            _extra_tasks,
        ): FinishInput,
              ctx: TaskContext| {
            async move {
                let mut patches: Vec<VersionJsonPatch> = loader_patches
                    .iter()
                    .map(|patch| (**patch).clone())
                    .collect();
                patches.extend(
                    builtin_patches
                        .iter()
                        .filter_map(|patch| patch.as_ref().clone()),
                );
                let views: Vec<PatchDependencyView<'_>> =
                    patches.iter().map(PatchDependencyView::from).collect();
                let order =
                    check_and_order_patches(&version.json, &views).map_err(issues_to_error)?;
                let patches: Vec<VersionJsonPatch> = order
                    .into_iter()
                    .map(|index| patches[index].clone())
                    .collect();
                let version_name = version.reference.name.as_str();
                write_version_and_history(&version.reference, version.json.clone(), &patches)
                    .await?;
                ctx.log(format!("已写入 {version_name}.json"));

                Ok(InstallOutcome {
                    version: version.reference.clone(),
                })
            }
        },
    )
}

/// 写盘前让主 jar 指向自己的版本目录，并清掉继承关系。
fn finish_version_json(document: &mut dmcl_mcmeta::vanilla::VersionJson, version_name: &str) {
    document.inherits_from = None;
    document.id = Some(version_name.to_string());
    document.jar = Some(version_name.to_string());
}

/// 应用 patch 并写出标准版本 JSON 与 `.dmcl/patches.json`；任一步失败时保持一致。
pub(crate) async fn write_version_and_history(
    reference: &VersionRef,
    base: dmcl_mcmeta::vanilla::VersionJson,
    patches: &[VersionJsonPatch],
) -> Result<()> {
    let built = build_version(base, patches);
    let mut document = built.version;
    finish_version_json(&mut document, &reference.name);
    write_json_pair_with_rollback(
        reference.json_path(),
        &document,
        patch_history_path(&reference.root, &reference.name),
        &built.history,
    )
    .await
}

/// 安装请求里的加载器版本 → 写入版本 patch 的版本号。
///
/// OptiFine 需要补 Minecraft 前缀；其余加载器直接使用请求里的版本。
pub(crate) fn loader_patch_version(kind: LoaderKind, mc_version: &str, version: &str) -> String {
    match kind {
        LoaderKind::OptiFine => format!("{mc_version}_{version}"),
        _ => version.to_string(),
    }
}

/// 安装图里统一检查加载器与内置补丁的依赖、冲突和顺序。
type ValidateSpecInput = Arc<ResolvedVersion>;
type ValidateSpecOutput = ResolvedVersion;

fn validate_install_spec_step(
    scope: InstallPatchScope,
) -> impl Task<ValidateSpecInput, ValidateSpecOutput> + 'static {
    task_fn(move |version: Arc<ResolvedVersion>, _ctx: TaskContext| {
        let scope = scope.clone();
        async move {
            let entries = scope.entries(&version.json);
            let (included, _) = select_patches(&version.json, &entries);
            if let Err(issues) = validate_patch_metas(&version.json, &included) {
                return Err(issues_to_error(issues));
            }
            Ok((*version).clone())
        }
    })
}

/// 安装图构造期的受限视图，供调用方在标准安装步骤之外追加自定义步骤 / Task。
///
/// 自定义任务与标准步骤处于同一张图、同一把实例锁下；它们只能写
/// `versions/<version_name>/` 内，失败或取消会随整张图回滚删除该目录。
pub struct InstallGraph<'a> {
    builder: &'a mut TaskGraphBuilder,
    options: &'a Arc<InstallOptions>,
    downloads: &'a Arc<DownloadContext>,
    created: &'a Handle<VersionRef>,
    validated: &'a Handle<ResolvedVersion>,
}

impl InstallGraph<'_> {
    /// 声明一个只用于显示的步骤。
    pub fn step(&mut self, name: impl Into<String>) -> StepId {
        self.builder.step(name)
    }

    /// 添加静态任务节点；语义与 [`TaskGraphBuilder::add`] 相同。
    pub fn add<D, T, O>(
        &mut self,
        step: StepId,
        name: impl Into<String>,
        deps: D,
        task: T,
    ) -> Handle<O>
    where
        D: dmcl_task::Deps,
        T: Task<D::Output, O> + 'static,
        O: Send + Sync + 'static,
    {
        self.builder.add(step, name, deps, task)
    }

    /// 版本目录创建完成的句柄，任务可依赖它写入版本目录。
    pub fn created(&self) -> &Handle<VersionRef> {
        self.created
    }

    /// 原版元数据与补丁依赖校验通过的句柄。
    pub fn validated(&self) -> &Handle<ResolvedVersion> {
        self.validated
    }

    /// 整张安装图共享的下载上下文，用于复用连接池、并发预算与全局进度。
    pub fn downloads(&self) -> &Arc<DownloadContext> {
        self.downloads
    }

    /// 安装参数。
    pub fn options(&self) -> &Arc<InstallOptions> {
        self.options
    }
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
/// 安装是「版本级原子」的：先取得实例锁，再占用 `versions/<version_name>`；目录已存在
/// 时直接报错（不会碰已有版本），只有占用成功后才会登记回滚动作，之后任何一步失败或被
/// 取消，都会删掉本次新建的版本目录，不留下半装的版本。
pub fn install_task(options: Arc<InstallOptions>, spec: InstallSpec) -> TaskGraph<InstallOutcome> {
    InstallTask::new(options, spec).build()
}

/// 与 [`install_task`] 相同，并允许在构图阶段追加一个自定义步骤 / Task。
///
/// 回调返回的 `Handle<()>` 会并入「完成」节点的依赖，所以自定义任务未结束或失败时安装
/// 不会成功；失败 / 取消仍按版本级回滚清理。需要多个扩展时用 [`InstallTask::extend`]。
pub fn install_task_with<F>(
    options: Arc<InstallOptions>,
    spec: InstallSpec,
    extend: F,
) -> TaskGraph<InstallOutcome>
where
    F: FnOnce(&mut InstallGraph<'_>) -> Handle<()>,
{
    let mut task = InstallTask::new(options, spec);
    task.extend(extend);
    task.build()
}

/// 安装图构造器：先建好标准安装步骤，再按需追加自定义步骤 / Task，最后 [`Self::build`]。
///
/// 每次 [`Self::extend`] 接收一个 `FnOnce` 并返回一个 `Handle<()>`，该句柄自动成为
/// 「完成」节点的依赖，同时返回给调用方以便后续扩展依赖前一个扩展。
pub struct InstallTask {
    builder: TaskGraphBuilder,
    options: Arc<InstallOptions>,
    downloads: Arc<DownloadContext>,
    created: Handle<VersionRef>,
    validated: Handle<ResolvedVersion>,
    patches: Vec<Handle<VersionJsonPatch>>,
    builtin_patches: Vec<Handle<Option<VersionJsonPatch>>>,
    client_jar: Handle<()>,
    assets: Handle<()>,
    libraries: Handle<()>,
    natives: Handle<()>,
    extra: Vec<Handle<()>>,
}

impl InstallTask {
    /// 按安装计划构造标准安装图（获取版本元数据 → 下载游戏文件 / 安装加载器）。
    pub fn new(options: Arc<InstallOptions>, spec: InstallSpec) -> Self {
        let mut builder = TaskGraphBuilder::new(format!("安装 {}", spec.version_name));
        let downloads = options.game.download_context(builder.progress());

        let metadata_step = builder.step("获取版本元数据");
        let download_step = builder.step("下载游戏文件");

        let locked = builder.add(
            metadata_step,
            "锁定实例",
            (),
            lock_instance_task(VersionRef::new(
                options.root_path.clone(),
                spec.version_name.clone(),
            )),
        );
        let created = builder.add(
            metadata_step,
            "创建版本目录",
            locked,
            create_version_dir(options.root_path.clone(), spec.version_name.clone()),
        );
        let resolved = builder.add(
            metadata_step,
            "获取版本 json",
            created.clone(),
            vanilla_metadata_step(options.clone(), spec.version_id.clone()),
        );
        let patch_scope = InstallPatchScope {
            mc_version: spec.version_id.clone(),
            loaders: spec.loaders.clone(),
            builtins: spec.builtin_patches.clone(),
        };
        let validated = builder.add(
            metadata_step,
            "检查补丁依赖",
            resolved,
            validate_install_spec_step(patch_scope.clone()),
        );
        let client_jar = builder.add(
            download_step,
            "下载版本 jar",
            validated.clone(),
            download_client_jar_step(options.clone(), downloads.clone()),
        );
        let assets = builder.add(
            download_step,
            "下载资源",
            validated.clone(),
            download_assets_step(options.clone(), downloads.clone()),
        );
        let libraries = builder.add(
            download_step,
            "下载原版依赖库",
            validated.clone(),
            download_libraries_step(options.clone(), downloads.clone()),
        );
        let natives = builder.add(
            download_step,
            "下载 natives",
            validated.clone(),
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
                    validated.clone(),
                    mc_version,
                    loader_version,
                ),
                LoaderKind::OptiFine => add_optifine_install(
                    &mut builder,
                    step,
                    options.clone(),
                    downloads.clone(),
                    validated.clone(),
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
                    validated.clone(),
                    version_name,
                    mc_version,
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
                    validated.clone(),
                    version_name,
                    mc_version,
                    loader_version,
                ),
            };
            patches.push(patch);
        }

        let mut builtin_patches = Vec::new();
        for request in &spec.builtin_patches {
            let builtin = request.patch;
            let step = builder.step(format!("安装 {}", builtin.name));
            let task = crate::patch::builtin_task(
                builtin,
                BuiltinPatchContext {
                    options: options.clone(),
                    downloads: downloads.clone(),
                },
                request.optional,
                patch_scope.clone(),
            );
            let patch = builder.add(
                step,
                format!("安装 {}", builtin.name),
                validated.clone(),
                task,
            );
            builtin_patches.push(patch);
        }

        Self {
            builder,
            options,
            downloads,
            created,
            validated,
            patches,
            builtin_patches,
            client_jar,
            assets,
            libraries,
            natives,
            extra: Vec::new(),
        }
    }

    /// 追加一个自定义扩展；扩展返回的句柄自动并入「完成」节点依赖。
    ///
    /// 扩展声明的步骤排在「完成」之前；自定义任务只能写 `versions/<version_name>/` 内。
    pub fn extend<F>(&mut self, extend: F) -> Handle<()>
    where
        F: FnOnce(&mut InstallGraph<'_>) -> Handle<()>,
    {
        let handle = {
            let mut graph = InstallGraph {
                builder: &mut self.builder,
                options: &self.options,
                downloads: &self.downloads,
                created: &self.created,
                validated: &self.validated,
            };
            extend(&mut graph)
        };
        self.extra.push(handle.clone());
        handle
    }

    /// 添加「完成」节点并产出可运行的安装任务图。
    pub fn build(self) -> TaskGraph<InstallOutcome> {
        let mut builder = self.builder;
        let finish = builder.step("完成");
        let sink = builder.add(
            finish,
            "写入版本 JSON 与补丁历史",
            (
                self.validated,
                self.patches,
                self.builtin_patches,
                self.client_jar,
                self.assets,
                self.libraries,
                self.natives,
                self.extra,
            ),
            finish_step(),
        );
        builder.build(sink).expect("安装图的最终节点由构造保证")
    }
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
        let locked = builder.add(
            step,
            "锁定实例",
            (),
            lock_instance_task(VersionRef::new(root.clone(), "../逃逸")),
        );
        let created = builder.add(
            step,
            "创建版本目录",
            locked,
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
        let locked = builder.add(
            step,
            "锁定实例",
            (),
            lock_instance_task(VersionRef::new(root.clone(), "1.0")),
        );
        let created = builder.add(
            step,
            "创建版本目录",
            locked,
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
        let locked = builder.add(
            step,
            "锁定实例",
            (),
            lock_instance_task(VersionRef::new(root.clone(), "1.0")),
        );
        let created = builder.add(
            step,
            "创建版本目录",
            locked,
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
    fn install_task_extensions_add_steps_before_finish_and_join_them() {
        let options = options("/tmp/.minecraft");
        let mut task = InstallTask::new(options, InstallSpec::new("1.20.1", "1.20.1"));
        let first = task.extend(|graph| {
            let step = graph.step("自定义步骤一");
            let created = graph.created().clone();
            graph.add(
                step,
                "第一步",
                created,
                task_fn(|_: Arc<VersionRef>, _ctx| async move { Ok(()) }),
            )
        });
        let _second = task.extend(move |graph| {
            let step = graph.step("自定义步骤二");
            graph.add(
                step,
                "第二步",
                first,
                task_fn(|_: Arc<()>, _ctx| async move { Ok(()) }),
            )
        });

        let graph = task.build();
        let names: Vec<_> = graph.steps().iter().map(|step| step.name.clone()).collect();
        let finish = names.iter().position(|name| name == "完成").unwrap();
        let first_step = names
            .iter()
            .position(|name| name == "自定义步骤一")
            .unwrap();
        let second_step = names
            .iter()
            .position(|name| name == "自定义步骤二")
            .unwrap();
        assert!(first_step < finish && second_step < finish, "{names:?}");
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
    }

    #[test]
    fn default_builtin_patches_add_their_install_steps_only_when_available() {
        let graph = install_task(
            options("/tmp/.minecraft"),
            InstallSpec::new("1.8.9", "1.8.9").with_default_builtin_patches("2015-07-29"),
        );
        let names: Vec<_> = graph.steps().iter().map(|step| step.name.clone()).collect();
        assert_eq!(
            names.iter().position(|name| name == "安装 LWJGL2 IME Fix"),
            names.len().checked_sub(2),
            "{names:?}"
        );

        let graph = install_task(
            options("/tmp/.minecraft"),
            InstallSpec::new("1.20.1", "1.20.1").with_default_builtin_patches("2023-06-12"),
        );
        let names: Vec<_> = graph.steps().iter().map(|step| step.name.clone()).collect();
        assert!(
            !names.iter().any(|name| name.contains("LWJGL2 IME Fix")),
            "{names:?}"
        );
    }

    #[test]
    fn builtin_patches_are_not_added_twice_and_explicit_wins() {
        let builtin = crate::builtin_patch("lwjgl2-ime-fix").unwrap();
        let spec = InstallSpec::new("1.8.9", "1.8.9")
            .with_builtin_patch(builtin)
            .with_builtin_patch(builtin)
            .with_default_builtin_patches("2015-07-29");
        assert_eq!(spec.builtin_patches.len(), 1);
        assert!(!spec.builtin_patches[0].optional);

        let spec = InstallSpec::new("1.8.9", "1.8.9")
            .with_default_builtin_patches("2015-07-29")
            .with_default_builtin_patches("2015-07-29");
        assert_eq!(spec.builtin_patches.len(), 1);
        assert!(spec.builtin_patches[0].optional);

        let spec = InstallSpec::new("1.8.9", "1.8.9")
            .with_default_builtin_patches("2015-07-29")
            .with_builtin_patch(builtin);
        assert_eq!(spec.builtin_patches.len(), 1);
        assert!(!spec.builtin_patches[0].optional);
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
