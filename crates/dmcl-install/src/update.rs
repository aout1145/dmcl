//! 调整已安装实例的补丁。
//!
//! 只处理由 Dacite 安装的实例：`.dmcl/patches.json` 保存原版快照与已应用的 patch，
//! 更新时以该快照为基底按目标列表重放：加载器与内置补丁按需复用或重新安装，原始
//! patch 原样应用；更新图先取得实例锁再读取与写盘。

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use anyhow::{Result, bail};
use dmcl_download::DownloadContext;
use dmcl_game::{InstanceLock, ResolvedVersion, VersionRef, hold_instance_lock_task};
use dmcl_mcpatch::{PatchHistory, PatchVersion, VersionJsonPatch, read_patch_history_sync};
use dmcl_task::{Handle, StepId, Task, TaskGraph, TaskGraphBuilder, task_fn};

use crate::loader::fabric::add_fabric_install;
use crate::loader::forge::add_forge_install;
use crate::loader::neoforge::add_neoforge_install;
use crate::loader::optifine::add_optifine_install;
use crate::options::InstallOptions;
use crate::patch::{
    BuiltinPatch, BuiltinPatchContext, PatchMeta, issues_to_error, validate_patch_metas,
};
use crate::spec::{
    InstallOutcome, LoaderKind, LoaderRequest, download_client_jar_step, download_libraries_step,
    write_version_and_history,
};

/// 一次补丁调整。
#[derive(Debug, Clone)]
pub struct PatchUpdate {
    /// 已安装实例的版本名（`versions/<名称>`）。
    pub version_name: String,
    /// 目标补丁列表，按应用顺序排列。
    pub patches: Vec<PatchRequest>,
}

/// 目标列表里的一项。
#[derive(Debug, Clone)]
pub enum PatchRequest {
    /// 安装或复用加载器 patch。
    Loader(LoaderRequest),
    /// 安装或复用内置补丁。
    Builtin(&'static BuiltinPatch),
    /// 原样应用的已有 patch，不重新生成。
    Patch(Box<VersionJsonPatch>),
}

/// 一次加载器调整。
#[derive(Debug, Clone)]
pub struct LoaderUpdate {
    /// 已安装实例的版本名（`versions/<名称>`）。
    pub version_name: String,
    /// 目标加载器；`version` 与安装时使用的一致（Forge 是 `full_name`，OptiFine 不带
    /// Minecraft 前缀）。
    pub loaders: Vec<LoaderRequest>,
}

/// 已安装实例更新图的构造视图，供调用方追加与加载器 / 补丁更新并行的自定义任务。
pub struct UpdateGraph<'a> {
    builder: &'a mut TaskGraphBuilder,
    options: &'a Arc<InstallOptions>,
    downloads: &'a Arc<DownloadContext>,
    start: Handle<()>,
}

impl UpdateGraph<'_> {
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

    /// 实例锁已持有、版本历史已读取的句柄；追加任务依赖它即可与加载器 / 补丁安装并行。
    pub fn start(&self) -> Handle<()> {
        self.start.clone()
    }

    /// 安装参数。
    pub fn options(&self) -> &Arc<InstallOptions> {
        self.options
    }

    /// 整张更新图共享的下载上下文。
    pub fn downloads(&self) -> &Arc<DownloadContext> {
        self.downloads
    }
}

/// 构图前已经确定好来源的一项。
enum PlannedPatch {
    /// 直接使用已存的 patch。
    Reuse(Box<VersionJsonPatch>),
    /// 需要重新安装的加载器。
    Loader(LoaderRequest),
    /// 需要重新安装的内置补丁。
    Builtin(&'static BuiltinPatch),
}

/// 构图前从补丁历史读出的更新计划。
struct UpdatePlan {
    base: ResolvedVersion,
    mc_version: String,
    has_forge: bool,
    patches: Vec<PlannedPatch>,
}

/// 调整某个已安装实例的补丁列表，返回可直接运行的任务图。
///
/// 实例必须带 `.dmcl/patches.json` 历史，否则报错。先取得实例锁再读取历史、构图；运行期间
/// 重写版本 JSON 与 `.dmcl/patches.json`，下载的库作为共享缓存保留。
pub async fn update_patches_task(
    options: Arc<InstallOptions>,
    update: PatchUpdate,
) -> Result<TaskGraph<InstallOutcome>> {
    let reference = VersionRef::new(options.root_path.clone(), update.version_name.clone());
    let lock = InstanceLock::acquire(&reference).await;
    let history = read_history(&options.root_path, &update.version_name)?;
    let name = format!("调整 {}", update.version_name);
    update_task_with(
        options,
        update.version_name,
        &update.patches,
        &history,
        lock,
        name,
        |graph| graph.start(),
    )
}

/// 调整某个已安装实例的加载器，保留其余 patch 的原有顺序。
pub async fn update_loaders_task(
    options: Arc<InstallOptions>,
    update: LoaderUpdate,
) -> Result<TaskGraph<InstallOutcome>> {
    update_loaders_task_with(options, update, |graph| graph.start()).await
}

/// 与 [`update_loaders_task`] 相同，并允许追加与加载器安装并行的自定义任务。
///
/// 回调返回的句柄会并入「完成」节点的依赖：追加任务和加载器安装都成功后才写入版本 JSON
/// 与补丁历史，任一失败时整张更新图失败，不写回新的加载器版本。追加任务与加载器安装共享
/// 实例锁、下载上下文与进度。
pub async fn update_loaders_task_with<F>(
    options: Arc<InstallOptions>,
    update: LoaderUpdate,
    extend: F,
) -> Result<TaskGraph<InstallOutcome>>
where
    F: FnOnce(&mut UpdateGraph<'_>) -> Handle<()>,
{
    let reference = VersionRef::new(options.root_path.clone(), update.version_name.clone());
    let lock = InstanceLock::acquire(&reference).await;
    let name = format!("调整 {} 的加载器", update.version_name);
    let history = read_history(&options.root_path, &update.version_name)?;
    let requests = loader_patch_requests(&history, &update.loaders)?;
    update_task_with(
        options,
        update.version_name,
        &requests,
        &history,
        lock,
        name,
        extend,
    )
}

/// 检查实例的内置补丁；有落后或不再适用的项时返回静默处理用的任务图，否则返回 `None`。
///
/// 只处理历史里已经启用的内置补丁：版本落后时重新安装，不再适用于当前版本时移除；
/// 不新增未启用的内置补丁，其余 patch 保持原顺序与原样。实例不是 Dacite 创建的或补丁
/// 历史读不出来时返回错误，由调用方决定是否忽略。
pub async fn upgrade_builtin_patches_task(
    options: Arc<InstallOptions>,
    version_name: impl Into<String>,
) -> Result<Option<TaskGraph<InstallOutcome>>> {
    let version_name = version_name.into();
    let reference = VersionRef::new(options.root_path.clone(), version_name.clone());
    let lock = InstanceLock::acquire(&reference).await;
    let Some(history) = read_patch_history_sync(&options.root_path, &version_name)? else {
        return Ok(None);
    };
    let base = &history.base;
    let mc_version = history
        .mc_version()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("无法从补丁历史判断 Minecraft 版本"))?;
    let existing = &history.applied;
    let views = patch_versions(existing);

    let mut requests = Vec::with_capacity(existing.len());
    let mut changed = false;
    for patch in existing {
        if let Some(request) = loader_request_for_patch(&mc_version, patch) {
            requests.push(PatchRequest::Loader(request));
        } else if let Some(builtin) = crate::patch::builtin_patch(&patch.id) {
            if !builtin.applies(base, &views) {
                changed = true;
                continue;
            }
            let meta = PatchMeta::builtin_for_base(builtin, base);
            if patch.version != builtin.version
                || patch.requires != meta.patch_requires
                || patch.conflicts != meta.conflicts
            {
                changed = true;
            }
            requests.push(PatchRequest::Builtin(builtin));
        } else {
            requests.push(PatchRequest::Patch(Box::new(patch.clone())));
        }
    }
    if !changed {
        return Ok(None);
    }
    let name = format!("调整 {version_name} 的补丁");
    update_task_with(
        options,
        version_name,
        &requests,
        &history,
        lock,
        name,
        |graph| graph.start(),
    )
    .map(Some)
}

fn patch_versions(patches: &[VersionJsonPatch]) -> Vec<PatchVersion<'_>> {
    patches
        .iter()
        .map(|patch| PatchVersion {
            id: &patch.id,
            version: &patch.version,
        })
        .collect()
}

/// 读取实例的补丁历史；所有更新流程都以同一份历史作为计划依据。
fn read_history(root: &Path, version_name: &str) -> Result<PatchHistory> {
    read_patch_history_sync(root, version_name)?
        .ok_or_else(|| anyhow::anyhow!("实例「{version_name}」不是由 Dacite 创建的，无法调整补丁"))
}

/// 已有的加载器 patch → 加载器安装请求；版本按 patch 里保存的值反推。
fn loader_request_for_patch(mc_version: &str, patch: &VersionJsonPatch) -> Option<LoaderRequest> {
    let kind = LoaderKind::from_patch_id(&patch.id)?;
    let version = match kind {
        LoaderKind::OptiFine => patch
            .version
            .strip_prefix(&format!("{mc_version}_"))
            .unwrap_or(&patch.version)
            .to_string(),
        _ => patch.version.clone(),
    };
    Some(LoaderRequest { kind, version })
}

/// 把「实例当前 patch 顺序 + 新加载器选择」翻译成完整的目标补丁列表。
fn loader_patch_requests(
    history: &PatchHistory,
    loaders: &[LoaderRequest],
) -> Result<Vec<PatchRequest>> {
    let mut requested = HashSet::new();
    for request in loaders {
        if !requested.insert(request.kind) {
            bail!("加载器 {} 被重复指定", request.kind.display_name());
        }
    }

    let base = &history.base;
    let existing = &history.applied;
    let views = patch_versions(existing);

    let mut requests = Vec::new();
    let mut included = HashSet::new();
    for patch in existing {
        if let Some(kind) = LoaderKind::from_patch_id(&patch.id) {
            if let Some(request) = loaders.iter().find(|request| request.kind == kind)
                && included.insert(kind)
            {
                requests.push(PatchRequest::Loader(request.clone()));
            }
        } else if let Some(builtin) = crate::patch::builtin_patch(&patch.id) {
            if builtin.applies(base, &views) {
                requests.push(PatchRequest::Builtin(builtin));
            }
        } else {
            requests.push(PatchRequest::Patch(Box::new(patch.clone())));
        }
    }
    let insert_at = requests
        .iter()
        .rposition(|request| matches!(request, PatchRequest::Loader(_)))
        .map_or(0, |index| index + 1);
    let mut offset = 0;
    for request in loaders {
        if included.insert(request.kind) {
            requests.insert(insert_at + offset, PatchRequest::Loader(request.clone()));
            offset += 1;
        }
    }
    Ok(requests)
}

/// 更新任务「写入版本 JSON 与补丁历史」节点的输入。
type UpdateFinishInput = (Arc<ResolvedVersion>, Vec<Arc<VersionJsonPatch>>, Arc<()>);

/// 构图：读取原版快照、整理复用项并为需要安装的补丁创建任务。
fn update_task_with<F>(
    options: Arc<InstallOptions>,
    version_name: String,
    requests: &[PatchRequest],
    history: &PatchHistory,
    lock: InstanceLock,
    task_name: String,
    extend: F,
) -> Result<TaskGraph<InstallOutcome>>
where
    F: FnOnce(&mut UpdateGraph<'_>) -> Handle<()>,
{
    let plan = plan_update(&options.root_path, &version_name, history, requests)?;
    let mut builder = TaskGraphBuilder::new(task_name);
    let mc_version = plan.mc_version.clone();
    let has_forge = plan.has_forge;

    let downloads = options.game.download_context(builder.progress());

    let prepare = builder.step("准备");
    let locked = builder.add(prepare, "锁定实例", (), hold_instance_lock_task(lock));
    let base = builder.add(prepare, "读取原版快照", locked, {
        let base = plan.base;
        task_fn(move |_lock: Arc<InstanceLock>, _ctx| {
            let base = base.clone();
            async move { Ok(base) }
        })
    });
    let start = builder.add(
        prepare,
        "准备更新",
        base.clone(),
        task_fn(|_base: Arc<ResolvedVersion>, _ctx| async move { Ok::<(), anyhow::Error>(()) }),
    );
    let prepared_patches: Arc<Vec<Option<VersionJsonPatch>>> = Arc::new(
        plan.patches
            .iter()
            .map(|patch| match patch {
                PlannedPatch::Reuse(patch) => Some(patch.as_ref().clone()),
                PlannedPatch::Loader(_) | PlannedPatch::Builtin(_) => None,
            })
            .collect(),
    );

    // Forge / NeoForge 的 processor 需要原版库和客户端 jar。
    let needs_installer_files = plan.patches.iter().any(|patch| {
        matches!(
            patch,
            PlannedPatch::Loader(request)
                if matches!(request.kind, LoaderKind::Forge | LoaderKind::NeoForge)
        )
    });
    let (client_jar, libraries, created) = if needs_installer_files {
        let step = builder.step("检查游戏文件");
        let libraries = builder.add(
            step,
            "检查原版依赖库",
            base.clone(),
            download_libraries_step(options.clone(), downloads.clone()),
        );
        let client_jar = builder.add(
            step,
            "检查版本 jar",
            base.clone(),
            download_client_jar_step(options.clone(), downloads.clone()),
        );
        let created = builder.add(
            prepare,
            "准备版本目录",
            base.clone(),
            task_fn(
                |version: Arc<ResolvedVersion>, _ctx| async move { Ok(version.reference.clone()) },
            ),
        );
        (Some(client_jar), Some(libraries), Some(created))
    } else {
        (None, None, None)
    };

    let mut generated = Vec::new();
    for patch in plan.patches {
        match patch {
            PlannedPatch::Reuse(_) => {}
            PlannedPatch::Loader(request) => {
                let step = builder.step(format!("安装 {}", request.kind.display_name()));
                let downloads = downloads.clone();
                let mc_version = mc_version.clone();
                let patch = match request.kind {
                    LoaderKind::Fabric => add_fabric_install(
                        &mut builder,
                        step,
                        options.clone(),
                        downloads,
                        base.clone(),
                        mc_version,
                        request.version,
                    ),
                    LoaderKind::Forge => add_forge_install(
                        &mut builder,
                        step,
                        options.clone(),
                        downloads,
                        created.clone().expect("Forge 安装前已准备版本目录"),
                        libraries.clone().expect("Forge 安装前已检查原版依赖库"),
                        client_jar.clone().expect("Forge 安装前已检查版本 jar"),
                        base.clone(),
                        version_name.clone(),
                        mc_version,
                        request.version,
                    ),
                    LoaderKind::NeoForge => add_neoforge_install(
                        &mut builder,
                        step,
                        options.clone(),
                        downloads,
                        created.clone().expect("NeoForge 安装前已准备版本目录"),
                        libraries.clone().expect("NeoForge 安装前已检查原版依赖库"),
                        client_jar.clone().expect("NeoForge 安装前已检查版本 jar"),
                        base.clone(),
                        version_name.clone(),
                        mc_version,
                        request.version,
                    ),
                    LoaderKind::OptiFine => add_optifine_install(
                        &mut builder,
                        step,
                        options.clone(),
                        downloads,
                        base.clone(),
                        mc_version,
                        request.version,
                        has_forge,
                    ),
                };
                generated.push(patch);
            }
            PlannedPatch::Builtin(builtin) => {
                let step = builder.step(format!("安装 {}", builtin.name));
                let task = (builtin.task)(BuiltinPatchContext {
                    options: options.clone(),
                    downloads: downloads.clone(),
                });
                let patch = builder.add(step, format!("安装 {}", builtin.name), base.clone(), task);
                generated.push(patch);
            }
        }
    }

    let extra = {
        let mut graph = UpdateGraph {
            builder: &mut builder,
            options: &options,
            downloads: &downloads,
            start: start.clone(),
        };
        extend(&mut graph)
    };
    let finish = builder.step("完成");
    let sink = builder.add(
        finish,
        "写入版本 JSON 与补丁历史",
        (base, generated, extra),
        task_fn(move |(base, generated, _extra): UpdateFinishInput, ctx| {
            let prepared_patches = Arc::clone(&prepared_patches);
            async move {
                let mut generated = generated.into_iter();
                let mut patches = Vec::with_capacity(prepared_patches.len());
                for slot in prepared_patches.iter() {
                    let patch = match slot {
                        Some(patch) => patch.clone(),
                        None => {
                            let patch = generated
                                .next()
                                .ok_or_else(|| anyhow::anyhow!("补丁任务数量与计划不一致"))?;
                            (*patch).clone()
                        }
                    };
                    patches.push(patch);
                }
                write_version_and_history(&base.reference, base.json.clone(), &patches).await?;
                ctx.log(format!("补丁已更新（{} 个 patch）", patches.len()));
                Ok(InstallOutcome {
                    version: base.reference.clone(),
                })
            }
        }),
    );
    builder.build(sink).map_err(Into::into)
}

/// 读取实例补丁历史，算出按目标顺序排列的复用 / 重新安装计划。
fn plan_update(
    root: &Path,
    version_name: &str,
    history: &PatchHistory,
    requests: &[PatchRequest],
) -> Result<UpdatePlan> {
    let base = history.base.clone();
    let mc_version = history
        .mc_version()
        .map(str::to_string)
        .ok_or_else(|| anyhow::anyhow!("无法从补丁历史判断 Minecraft 版本"))?;
    let existing = &history.applied;

    let mut existing_ids = HashSet::new();
    let mut existing_loader_kinds = HashSet::new();
    for patch in existing {
        if patch.id.trim().is_empty() {
            bail!("实例的 patch 历史里有缺少 id 的 patch");
        }
        if !existing_ids.insert(patch.id.to_ascii_lowercase()) {
            bail!("实例的 patch 历史里有重复的 id：{}", patch.id);
        }
        if let Some(kind) = LoaderKind::from_patch_id(&patch.id)
            && !existing_loader_kinds.insert(kind)
        {
            bail!(
                "实例的 patch 历史里有多个 {} patch，无法判断当前加载器",
                kind.display_name()
            );
        }
    }
    let existing_has_forge = existing_loader_kinds.contains(&LoaderKind::Forge);
    let has_forge = requests
        .iter()
        .any(|request| matches!(request, PatchRequest::Loader(loader) if loader.kind == LoaderKind::Forge));

    let mut planned = Vec::with_capacity(requests.len());
    let mut metas = Vec::with_capacity(requests.len());
    let mut requested_ids = HashSet::new();
    for request in requests {
        match request {
            PatchRequest::Loader(request) => {
                let id = request.kind.as_str().to_ascii_lowercase();
                if !requested_ids.insert(id) {
                    bail!("patch id「{}」被重复指定", request.kind.as_str());
                }
                let meta =
                    PatchMeta::loader(request.kind, &request.version, &mc_version, has_forge);
                let expected = meta.version.clone();
                let existing_patch = existing
                    .iter()
                    .find(|patch| LoaderKind::from_patch_id(&patch.id) == Some(request.kind));
                let same_forge_context = if request.kind == LoaderKind::OptiFine {
                    match existing_patch {
                        Some(patch) if patch.requires.is_empty() => existing_has_forge == has_forge,
                        Some(patch) => patch_requires_forge(patch) == has_forge,
                        None => false,
                    }
                } else {
                    true
                };
                match existing_patch {
                    Some(patch) if patch.version == expected && same_forge_context => {
                        planned.push(PlannedPatch::Reuse(Box::new(backfill_meta(
                            (*patch).clone(),
                            &meta,
                        ))));
                    }
                    _ => planned.push(PlannedPatch::Loader(request.clone())),
                }
                metas.push(meta);
            }
            PatchRequest::Builtin(builtin) => {
                if !requested_ids.insert(builtin.id.to_ascii_lowercase()) {
                    bail!("patch id「{}」被重复指定", builtin.id);
                }
                let meta = PatchMeta::builtin_for_base(builtin, &base);
                let existing_patch = existing
                    .iter()
                    .find(|patch| patch.id.eq_ignore_ascii_case(builtin.id));
                match existing_patch {
                    Some(patch) if patch.version == builtin.version => {
                        planned.push(PlannedPatch::Reuse(Box::new(backfill_meta(
                            (*patch).clone(),
                            &meta,
                        ))));
                    }
                    _ => planned.push(PlannedPatch::Builtin(builtin)),
                }
                metas.push(meta);
            }
            PatchRequest::Patch(patch) => {
                if patch.id.trim().is_empty() {
                    bail!("补丁缺少 id");
                }
                if crate::patch::is_reserved_patch_id(&patch.id) {
                    bail!("补丁 id「{}」是保留标识", patch.id);
                }
                if !requested_ids.insert(patch.id.to_ascii_lowercase()) {
                    bail!("patch id「{}」被重复指定", patch.id);
                }
                patch.validate_requirements()?;
                metas.push(PatchMeta::from_patch(patch));
                planned.push(PlannedPatch::Reuse(patch.clone()));
            }
        }
    }

    let order = validate_patch_metas(&base, &metas).map_err(issues_to_error)?;
    let mut slots: Vec<Option<PlannedPatch>> = planned.into_iter().map(Some).collect();
    let patches = order
        .into_iter()
        .map(|index| slots[index].take().expect("依赖排序下标不重复"))
        .collect();

    Ok(UpdatePlan {
        base: ResolvedVersion {
            reference: VersionRef::new(root, version_name),
            json: base,
            history: None,
            history_error: None,
        },
        mc_version,
        has_forge,
        patches,
    })
}

fn patch_requires_forge(patch: &VersionJsonPatch) -> bool {
    dmcl_mcpatch::requires_patch(&patch.requires, "forge")
}

/// 复用旧 patch 时补齐依赖元数据，让写回的安装历史自描述。
fn backfill_meta(mut patch: VersionJsonPatch, meta: &PatchMeta) -> VersionJsonPatch {
    patch.requires = meta.patch_requires.clone();
    patch.conflicts = meta.conflicts.clone();
    patch
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::loader_patch_version;
    use dmcl_game::GameFilesOptions;
    use dmcl_java::{JavaOption, JreAutoInstall};
    use dmcl_mcmeta::layout::version_dir;
    use dmcl_mcmeta::os::Arch;
    use dmcl_mcmeta::source::official_source;
    use dmcl_mcpatch::patch_history_path;
    use serde_json::json;

    fn root(tag: &str) -> std::path::PathBuf {
        let root =
            std::env::temp_dir().join(format!("dmcl-install-patches-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(version_dir(&root, "inst")).unwrap();
        root
    }

    fn options(root: &Path) -> Arc<InstallOptions> {
        let java = Arc::new(JavaOption {
            path: std::path::PathBuf::from("/nonexistent/java"),
            major: 17,
            arch: Arch::X86_64,
        });
        Arc::new(InstallOptions::new(
            root,
            GameFilesOptions::new(official_source()),
            java,
            JreAutoInstall::new(root.join("runtime")),
        ))
    }

    fn load_history(root: &Path) -> PatchHistory {
        read_patch_history_sync(root, "inst")
            .unwrap()
            .expect("应当存在补丁历史")
    }

    fn write_instance(root: &Path, patches: serde_json::Value) {
        let path = dmcl_mcmeta::layout::version_json_path(root, "inst");
        std::fs::write(
            &path,
            serde_json::to_string(&json!({"id": "inst"})).unwrap(),
        )
        .unwrap();
        let history_path = patch_history_path(root, "inst");
        let serde_json::Value::Array(mut entries) = patches else {
            panic!("patches 需要是数组");
        };
        if entries.is_empty() {
            let _ = std::fs::remove_file(history_path);
            return;
        }
        let base = entries.remove(0);
        std::fs::create_dir_all(history_path.parent().unwrap()).unwrap();
        std::fs::write(
            &history_path,
            serde_json::to_string(&json!({
                "format": dmcl_mcpatch::HISTORY_FORMAT,
                "base": base,
                "applied": serde_json::Value::Array(entries),
            }))
            .unwrap(),
        )
        .unwrap();
    }

    fn request(kind: LoaderKind, version: &str) -> LoaderRequest {
        LoaderRequest {
            kind,
            version: version.to_string(),
        }
    }

    fn planned(plan: &UpdatePlan) -> Vec<String> {
        plan.patches
            .iter()
            .map(|patch| match patch {
                PlannedPatch::Reuse(patch) => format!("reuse:{}", patch.id),
                PlannedPatch::Loader(request) => format!("loader:{}", request.kind),
                PlannedPatch::Builtin(builtin) => format!("builtin:{}", builtin.id),
            })
            .collect()
    }

    fn patch(id: &str, name: &str, version: &str) -> serde_json::Value {
        json!({"id": id, "name": name, "version": version})
    }

    fn builtin_patch_json(
        builtin: &crate::BuiltinPatch,
        base: &serde_json::Value,
    ) -> serde_json::Value {
        let base: dmcl_mcmeta::vanilla::VersionJson = serde_json::from_value(base.clone()).unwrap();
        let mut value = patch(builtin.id, builtin.name, builtin.version);
        value["requires"] = serde_json::to_value(builtin.generated_requirements(&base)).unwrap();
        value["conflicts"] = serde_json::to_value(builtin.conflicts()).unwrap();
        value
    }

    #[test]
    fn optifine_patch_version_has_the_minecraft_prefix() {
        assert_eq!(
            loader_patch_version(LoaderKind::OptiFine, "1.20.1", "HD_U_I6"),
            "1.20.1_HD_U_I6"
        );
        assert_eq!(
            loader_patch_version(LoaderKind::Forge, "1.20.1", "1.20.1-47.2.0"),
            "1.20.1-47.2.0"
        );
    }

    #[test]
    fn unchanged_loaders_are_reused() {
        let root = root("reuse");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("forge", "Forge", "1.20.1-47.2.0"),
                patch("optifine", "OptiFine", "1.20.1_HD_U_I6")
            ]),
        );
        let loaders = vec![
            request(LoaderKind::Forge, "1.20.1-47.2.0"),
            request(LoaderKind::OptiFine, "HD_U_I6"),
        ];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let plan = plan_update(&root, "inst", &load_history(&root), &requests).unwrap();
        assert_eq!(planned(&plan), ["reuse:forge", "reuse:optifine"]);
        assert!(plan.has_forge);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn changing_one_loader_regenerates_only_that_loader() {
        let root = root("change");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("forge", "Forge", "1.20.1-47.2.0"),
                patch("optifine", "OptiFine", "1.20.1_HD_U_I6")
            ]),
        );
        let loaders = vec![
            request(LoaderKind::Forge, "1.20.1-47.3.0"),
            request(LoaderKind::OptiFine, "HD_U_I6"),
        ];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let plan = plan_update(&root, "inst", &load_history(&root), &requests).unwrap();
        assert_eq!(planned(&plan), ["loader:forge", "reuse:optifine"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn removing_forge_regenerates_optifine_for_the_new_context() {
        let root = root("drop-forge");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("forge", "Forge", "1.20.1-47.2.0"),
                patch("optifine", "OptiFine", "1.20.1_HD_U_I6")
            ]),
        );
        let loaders = vec![request(LoaderKind::OptiFine, "HD_U_I6")];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let plan = plan_update(&root, "inst", &load_history(&root), &requests).unwrap();
        assert_eq!(planned(&plan), ["loader:optifine"]);
        assert!(!plan.has_forge);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn custom_patches_are_kept_in_place_and_patchless_instances_are_rejected() {
        let root = root("unknown");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("custom", "Custom Patch", "1")
            ]),
        );
        let loaders = vec![request(LoaderKind::Fabric, "0.15.0")];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let plan = plan_update(&root, "inst", &load_history(&root), &requests).unwrap();
        assert_eq!(planned(&plan), ["loader:fabric", "reuse:custom"]);

        write_instance(&root, json!([]));
        let update = LoaderUpdate {
            version_name: "inst".to_string(),
            loaders,
        };
        assert!(update_loaders_task(options(&root), update).await.is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn new_loaders_are_inserted_after_the_last_loader() {
        let root = root("insert-new-loader");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("forge", "Forge", "1.20.1-47.2.0"),
                patch("optifine", "OptiFine", "1.20.1_HD_U_I6"),
                patch("custom", "Custom", "1")
            ]),
        );
        let loaders = vec![
            request(LoaderKind::Forge, "1.20.1-47.2.0"),
            request(LoaderKind::OptiFine, "HD_U_I6"),
            request(LoaderKind::Fabric, "0.15.0"),
        ];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let keys: Vec<&str> = requests
            .iter()
            .map(|request| match request {
                PatchRequest::Loader(loader) => loader.kind.as_str(),
                PatchRequest::Builtin(patch) => patch.id,
                PatchRequest::Patch(patch) => patch.id.as_str(),
            })
            .collect();
        assert_eq!(keys, ["forge", "optifine", "fabric", "custom"]);

        // 没有保留的加载器时，新增加载器落在原列表最前面。
        write_instance(
            &root,
            json!([{"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"}, patch("custom", "Custom", "1")]),
        );
        let loaders = vec![request(LoaderKind::Fabric, "0.15.0")];
        let requests = loader_patch_requests(&load_history(&root), &loaders).unwrap();
        let keys: Vec<&str> = requests
            .iter()
            .map(|request| match request {
                PatchRequest::Loader(loader) => loader.kind.as_str(),
                PatchRequest::Builtin(patch) => patch.id,
                PatchRequest::Patch(patch) => patch.id.as_str(),
            })
            .collect();
        assert_eq!(keys, ["fabric", "custom"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn duplicate_loader_patches_are_rejected() {
        let root = root("duplicate");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("forge", "Forge", "1.20.1-47.2.0"),
                patch("forge", "Forge", "1.20.1-47.3.0")
            ]),
        );
        let update = LoaderUpdate {
            version_name: "inst".to_string(),
            loaders: vec![request(LoaderKind::Forge, "1.20.1-47.2.0")],
        };
        assert!(update_loaders_task(options(&root), update).await.is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn reusing_everything_builds_a_graph_without_installer_steps() {
        let root = root("graph-reuse");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"},
                patch("fabric", "Fabric", "0.15.0")
            ]),
        );
        let update = LoaderUpdate {
            version_name: "inst".to_string(),
            loaders: vec![request(LoaderKind::Fabric, "0.15.0")],
        };

        let graph = update_loaders_task(options(&root), update).await.unwrap();
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert_eq!(names, ["准备", "完成"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn adding_a_loader_builds_its_install_step() {
        let root = root("graph-add");
        write_instance(
            &root,
            json!([{"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00"}]),
        );
        let update = LoaderUpdate {
            version_name: "inst".to_string(),
            loaders: vec![request(LoaderKind::Fabric, "0.15.0")],
        };

        let graph = update_loaders_task(options(&root), update).await.unwrap();
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert!(names.contains(&"安装 Fabric"), "{names:?}");
        assert_eq!(names.last().copied(), Some("完成"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn builtins_reuse_matching_patches_and_reinstall_outdated_ones() {
        let root = root("builtin");
        let base = json!({
            "id": "1.8.9",
            "releaseTime": "2015-12-09T10:00:00+00:00",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"}]
        });
        let builtin = crate::builtin_patch("lwjgl2-ime-fix").unwrap();
        write_instance(
            &root,
            json!([
                base,
                patch("lwjgl2-ime-fix", "LWJGL2 IME Fix", builtin.version)
            ]),
        );
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![PatchRequest::Builtin(builtin)],
        };
        let graph = update_patches_task(options(&root), update).await.unwrap();
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert_eq!(names, ["准备", "完成"]);
        drop(graph);

        write_instance(
            &root,
            json!([base, patch("lwjgl2-ime-fix", "LWJGL2 IME Fix", "0.0.1")]),
        );
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![PatchRequest::Builtin(builtin)],
        };
        let graph = update_patches_task(options(&root), update).await.unwrap();
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert!(names.contains(&"安装 LWJGL2 IME Fix"), "{names:?}");
        assert_eq!(names.last().copied(), Some("完成"));

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn a_builtin_rejects_versions_it_does_not_apply_to() {
        let root = root("builtin-unsupported");
        write_instance(
            &root,
            json!([{"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []}]),
        );
        let builtin = crate::builtin_patch("lwjgl2-ime-fix").unwrap();
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![PatchRequest::Builtin(builtin)],
        };
        assert!(update_patches_task(options(&root), update).await.is_err());

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn loader_update_removes_inapplicable_builtins() {
        let root = root("loader-drop-builtin");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []},
                patch("lwjgl2-ime-fix", "LWJGL2 IME Fix", "0.0.1"),
                patch("custom", "Custom", "1")
            ]),
        );
        let requests = loader_patch_requests(&load_history(&root), &[]).unwrap();
        let keys: Vec<&str> = requests
            .iter()
            .map(|request| match request {
                PatchRequest::Loader(loader) => loader.kind.as_str(),
                PatchRequest::Builtin(patch) => patch.id,
                PatchRequest::Patch(patch) => patch.id.as_str(),
            })
            .collect();
        assert_eq!(keys, ["custom"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn reusing_patches_rewrites_the_version_json() {
        let root = root("run-reuse");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "type": "release", "libraries": []},
                {
                    "id": "fabric",
                    "name": "Fabric",
                    "version": "0.15.0",
                    "mainClass": "net.fabricmc.loader.impl.launch.knot.KnotClient",
                    "libraries": [{"name": "net.fabricmc:fabric-loader:0.15.0"}]
                }
            ]),
        );
        let update = LoaderUpdate {
            version_name: "inst".to_string(),
            loaders: vec![request(LoaderKind::Fabric, "0.15.0")],
        };

        update_loaders_task(options(&root), update)
            .await
            .unwrap()
            .run(|_| {})
            .await
            .unwrap();

        let document: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dmcl_mcmeta::layout::version_json_path(&root, "inst"))
                .unwrap(),
        )
        .unwrap();
        assert_eq!(document["id"], "inst");
        assert_eq!(document["jar"], "inst");
        assert_eq!(
            document["mainClass"],
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        assert!(document.get("dmcl-patches").is_none());
        let history = load_history(&root);
        assert_eq!(history.applied.len(), 1);
        assert_eq!(history.mc_version(), Some("1.20.1"));
        assert_eq!(history.applied[0].id, "fabric");
        assert_eq!(history.applied[0].name, "Fabric");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn a_builtin_checks_its_full_applicability_requirements() {
        let root = root("builtin-release-range");
        let base = json!({
            "id": "1.8.9",
            "releaseTime": "2023-01-01T00:00:00+00:00",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"}]
        });
        write_instance(&root, json!([base]));
        let builtin = crate::builtin_patch("lwjgl2-ime-fix").unwrap();
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![PatchRequest::Builtin(builtin)],
        };
        let err = update_patches_task(options(&root), update)
            .await
            .err()
            .expect("发布时间不在适用范围内应报错");
        assert!(format!("{err:#}").contains("发布时间"), "{err:#}");

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn user_patches_cannot_use_reserved_ids() {
        let root = root("reserved");
        write_instance(
            &root,
            json!([{"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []}]),
        );
        for id in ["forge", "Forge", "lwjgl2-ime-fix", "LWJGL2-IME-FIX"] {
            let patch: VersionJsonPatch = serde_json::from_value(patch(id, "Patch", "1")).unwrap();
            let update = PatchUpdate {
                version_name: "inst".to_string(),
                patches: vec![PatchRequest::Patch(Box::new(patch))],
            };
            assert!(
                update_patches_task(options(&root), update).await.is_err(),
                "{id} 应被拒绝"
            );
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn builtin_upgrade_only_runs_for_outdated_builtins() {
        let root = root("upgrade-builtin");
        let base = json!({
            "id": "1.8.9",
            "releaseTime": "2015-12-09T10:00:00+00:00",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209"}]
        });
        let builtin = crate::builtin_patch("lwjgl2-ime-fix").unwrap();
        write_instance(
            &root,
            json!([
                base.clone(),
                patch("forge", "Forge", "1.8.9-11.15.1.2318"),
                builtin_patch_json(builtin, &base),
                patch("custom", "Custom", "1")
            ]),
        );
        let result = upgrade_builtin_patches_task(options(&root), "inst")
            .await
            .unwrap();
        assert!(result.is_none());

        write_instance(
            &root,
            json!([
                base,
                patch("forge", "Forge", "1.8.9-11.15.1.2318"),
                patch("lwjgl2-ime-fix", "LWJGL2 IME Fix", "0.0.1"),
                patch("custom", "Custom", "1")
            ]),
        );
        let graph = upgrade_builtin_patches_task(options(&root), "inst")
            .await
            .unwrap()
            .expect("旧版本应生成升级任务");
        let names: Vec<&str> = graph
            .steps()
            .iter()
            .map(|step| step.name.as_str())
            .collect();
        assert!(names.contains(&"安装 LWJGL2 IME Fix"), "{names:?}");
        assert!(
            names
                .iter()
                .all(|name| !name.contains("Forge") && !name.contains("OptiFine")),
            "加载器补丁应复用：{names:?}"
        );
        drop(graph);

        // 不是 Dacite 创建的实例不生成任务。
        write_instance(&root, json!([]));
        assert!(
            upgrade_builtin_patches_task(options(&root), "inst")
                .await
                .unwrap()
                .is_none()
        );

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn builtin_upgrade_removes_patches_that_no_longer_apply() {
        let root = root("upgrade-unsupported");
        let base =
            json!({"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []});
        write_instance(
            &root,
            json!([
                base,
                patch("lwjgl2-ime-fix", "LWJGL2 IME Fix", "0.0.1"),
                patch("custom", "Custom", "1")
            ]),
        );
        let graph = upgrade_builtin_patches_task(options(&root), "inst")
            .await
            .unwrap()
            .expect("不适用时应生成清理任务");
        graph.run(|_| {}).await.unwrap();

        let history = load_history(&root);
        let ids: Vec<&str> = history
            .applied
            .iter()
            .map(|patch| patch.id.as_str())
            .collect();
        assert_eq!(ids, ["custom"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn patch_updates_apply_patches_in_the_requested_order() {
        let root = root("run-order");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []},
                patch("one", "Patch One", "1"),
                patch("two", "Patch Two", "1")
            ]),
        );
        let one: VersionJsonPatch = serde_json::from_value(patch("one", "Patch One", "1")).unwrap();
        let two: VersionJsonPatch = serde_json::from_value(patch("two", "Patch Two", "1")).unwrap();
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![
                PatchRequest::Patch(Box::new(two)),
                PatchRequest::Patch(Box::new(one)),
            ],
        };
        update_patches_task(options(&root), update)
            .await
            .unwrap()
            .run(|_| {})
            .await
            .unwrap();

        let history = load_history(&root);
        let ids: Vec<&str> = history
            .applied
            .iter()
            .map(|patch| patch.id.as_str())
            .collect();
        assert_eq!(ids, ["two", "one"]);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn user_patch_dependencies_are_checked_against_the_base_snapshot() {
        let root = root("user-deps");
        let base = json!({
            "id": "1.20.1",
            "releaseTime": "2023-06-12T13:00:00+00:00",
            "libraries": [{"name": "org.lwjgl.lwjgl:lwjgl:2.9.1"}]
        });
        write_instance(&root, json!([base]));

        let cases = [
            (
                json!({
                    "id": "needs-old-mc",
                    "name": "Needs Old MC",
                    "version": "1",
                    "requires": [{"kind": "minecraft", "version": "1.12.2"}]
                }),
                "Minecraft 版本 1.12.2",
            ),
            (
                json!({
                    "id": "needs-other-library",
                    "name": "Needs Library",
                    "version": "1",
                    "requires": [{
                        "kind": "library",
                        "name": "org.lwjgl.lwjgl:lwjgl",
                        "version": "2.9.3"
                    }]
                }),
                "2.9.3",
            ),
            (
                json!({
                    "id": "needs-forge",
                    "name": "Needs Forge",
                    "version": "1",
                    "requires": [{"kind": "patch", "id": "forge"}]
                }),
                "forge",
            ),
        ];
        for (value, expected) in cases {
            let patch: VersionJsonPatch = serde_json::from_value(value).unwrap();
            let update = PatchUpdate {
                version_name: "inst".to_string(),
                patches: vec![PatchRequest::Patch(Box::new(patch))],
            };
            let err = update_patches_task(options(&root), update)
                .await
                .err()
                .expect("应因缺少依赖失败");
            assert!(
                format!("{err:#}").contains(expected),
                "应提示 {expected}：{err:#}"
            );
        }

        let patch: VersionJsonPatch = serde_json::from_value(json!({
            "id": "compatible",
            "name": "Compatible",
            "version": "1",
            "requires": [
                {"kind": "minecraft", "version": {"min": "1.20", "max": "1.21"}},
                {
                    "kind": "library",
                    "name": "org.lwjgl.lwjgl:lwjgl",
                    "version": ["2.9.1", "2.9.4-nightly-20150209"]
                }
            ]
        }))
        .unwrap();
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![PatchRequest::Patch(Box::new(patch))],
        };
        let graph = update_patches_task(options(&root), update).await.unwrap();
        drop(graph);

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[tokio::test]
    async fn patch_dependencies_are_ordered_before_dependants() {
        let root = root("run-dep-order");
        write_instance(
            &root,
            json!([
                {"id": "1.20.1", "releaseTime": "2023-06-12T13:00:00+00:00", "libraries": []},
                patch("one", "Patch One", "1"),
                patch("two", "Patch Two", "1")
            ]),
        );
        let one: VersionJsonPatch = serde_json::from_value(json!({
            "id": "one",
            "name": "Patch One",
            "version": "1",
            "requires": [{"kind": "patch", "id": "two"}]
        }))
        .unwrap();
        let two: VersionJsonPatch = serde_json::from_value(patch("two", "Patch Two", "1")).unwrap();
        let update = PatchUpdate {
            version_name: "inst".to_string(),
            patches: vec![
                PatchRequest::Patch(Box::new(one)),
                PatchRequest::Patch(Box::new(two)),
            ],
        };
        update_patches_task(options(&root), update)
            .await
            .unwrap()
            .run(|_| {})
            .await
            .unwrap();

        let history = load_history(&root);
        let ids: Vec<String> = history.applied.into_iter().map(|patch| patch.id).collect();
        assert_eq!(ids, ["two", "one"]);

        std::fs::remove_dir_all(&root).unwrap();
    }
}
