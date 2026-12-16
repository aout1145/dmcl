//! 内置补丁：不由加载器产出、由启动器内置的版本改动。
//!
//! 每个内置补丁有稳定的 `id`、用户可读的名称与说明，以及一个返回安装 `Task` 的函数；
//! 启用时由安装 / 更新流程调用该函数拿到任务并放进任务图。任务接收原版版本，产出要
//! 应用的 [`VersionJsonPatch`]；下载库、运行安装器等副作用都由任务自己完成。

use std::fmt;
use std::sync::Arc;

use anyhow::{anyhow, Result};
use dmcl_download::DownloadContext;
use dmcl_game::ResolvedVersion;
use dmcl_mcmeta::vanilla::VersionJson;
use dmcl_mcpatch::{
    check_patch, DependencyContext, PatchDependencyView, PatchRequirement, PatchVersion,
    VersionJsonPatch,
};
use dmcl_task::{task_fn, Task, TaskContext};

use crate::loader::optifine::{optifine_conflicts, optifine_patch_requirements};
use crate::options::InstallOptions;
use crate::spec::{loader_patch_version, BuiltinPatchRequest, LoaderKind, LoaderRequest};

pub mod lwjgl2_ime_fix;

/// 内置补丁的安装任务。输入是解析后的原版版本，输出是它产出的 patch。
pub type BuiltinPatchTask = Box<dyn Task<Arc<ResolvedVersion>, VersionJsonPatch>>;

/// 根据原版快照计算生成 patch 的具体依赖。
pub(crate) type ConcreteRequirements = fn(&VersionJson) -> Option<Vec<PatchRequirement>>;

/// 创建内置补丁任务的上下文。
pub struct BuiltinPatchContext {
    pub options: Arc<InstallOptions>,
    pub downloads: Arc<DownloadContext>,
}

/// 判断依赖声明里能由发布时间直接确定的部分是否满足（用于默认启用预筛选）。
pub(crate) fn release_requirements_match(
    requirements: &[PatchRequirement],
    release_time: &str,
) -> bool {
    requirements.iter().all(|requirement| match requirement {
        PatchRequirement::Minecraft(minecraft) => minecraft
            .released
            .as_ref()
            .is_none_or(|range| range.matches(release_time).unwrap_or(false)),
        PatchRequirement::Library(_) | PatchRequirement::Patch(_) => true,
    })
}

/// 一个内置补丁的静态定义。
pub struct BuiltinPatch {
    /// 稳定标识，写进 `VersionJsonPatch::id`。
    pub id: &'static str,
    /// 给人看的名称，写进 `VersionJsonPatch::name`。
    pub name: &'static str,
    /// 给人看的说明。
    pub description: &'static str,
    /// 内置补丁的产物版本；已存 patch 版本相同时复用，不重新生成。
    pub version: &'static str,
    /// 适用时安装流程是否默认启用。
    pub default_enabled: bool,
    /// 适用性要求：对 Minecraft、libraries 与其他补丁的依赖。
    pub(crate) requires: fn() -> Vec<PatchRequirement>,
    /// 与 Minecraft、libraries 或其他补丁的冲突。
    pub(crate) conflicts: fn() -> Vec<PatchRequirement>,
    /// 生成 patch 时按原版快照写出具体依赖（例如实际命中的库版本）；返回 `None` 时
    /// 沿用适用性要求。
    pub(crate) concrete_requires: Option<ConcreteRequirements>,
    /// 返回安装该补丁的任务。
    pub task: fn(BuiltinPatchContext) -> BuiltinPatchTask,
}

impl BuiltinPatch {
    pub fn requirements(&self) -> Vec<PatchRequirement> {
        (self.requires)()
    }

    pub fn conflicts(&self) -> Vec<PatchRequirement> {
        (self.conflicts)()
    }

    /// 生成 patch 时应写入的具体依赖。
    pub fn generated_requirements(&self, base: &VersionJson) -> Vec<PatchRequirement> {
        self.concrete_requires
            .and_then(|requirements| requirements(base))
            .unwrap_or_else(|| self.requirements())
    }

    /// 检查补丁的依赖是否满足（不检查冲突）。
    pub fn applies(&self, base: &VersionJson, patches: &[PatchVersion<'_>]) -> bool {
        check_patch(
            &self.requirements(),
            &[],
            &DependencyContext::from_base(base, patches),
        )
        .is_empty()
    }

    /// 只按原版快照检查 Minecraft 与 libraries 依赖是否满足（不检查补丁间依赖与冲突）。
    pub fn applies_to_base(&self, base: &VersionJson) -> bool {
        self.applies(base, &[])
    }
}

/// 安装图使用的补丁规划输入：加载器请求与内置补丁请求。
#[derive(Debug, Clone)]
pub(crate) struct InstallPatchScope {
    pub mc_version: String,
    pub loaders: Vec<LoaderRequest>,
    pub builtins: Vec<BuiltinPatchRequest>,
}

impl InstallPatchScope {
    /// 按原版快照生成所有待校验的补丁元数据。
    pub(crate) fn entries(&self, base: &VersionJson) -> Vec<(PatchMeta, bool)> {
        let has_forge = self
            .loaders
            .iter()
            .any(|request| request.kind == LoaderKind::Forge);
        let mut entries = Vec::with_capacity(self.loaders.len() + self.builtins.len());
        for request in &self.loaders {
            entries.push((
                PatchMeta::loader(request.kind, &request.version, &self.mc_version, has_forge),
                false,
            ));
        }
        for request in &self.builtins {
            entries.push((
                PatchMeta::builtin_for_base(request.patch, base),
                request.optional,
            ));
        }
        entries
    }
}

/// 可选补丁因依赖或冲突不满足被跳过时的记录。
#[derive(Debug, Clone)]
pub(crate) struct SkippedPatch {
    pub id: String,
    pub issues: Vec<String>,
}

/// 过滤掉依赖或冲突不满足的可选补丁；必选补丁保留，交由后续校验报错。
pub(crate) fn select_patches(
    base: &VersionJson,
    entries: &[(PatchMeta, bool)],
) -> (Vec<PatchMeta>, Vec<SkippedPatch>) {
    let mut included: Vec<usize> = (0..entries.len()).collect();
    let mut skipped = Vec::new();
    loop {
        let versions: Vec<PatchVersion<'_>> = included
            .iter()
            .map(|&index| PatchVersion {
                id: &entries[index].0.id,
                version: &entries[index].0.version,
            })
            .collect();
        let ctx = DependencyContext::from_base(base, &versions);
        let mut removed = None;
        for (position, &index) in included.iter().enumerate() {
            let (meta, optional) = &entries[index];
            if !*optional {
                continue;
            }
            let mut issues = check_patch(&meta.requires, &meta.conflicts, &ctx);
            if issues.is_empty() {
                if let Some(other) = included.iter().find_map(|&other_index| {
                    let other = &entries[other_index].0;
                    (other_index != index
                        && conflict_targets_patch(&other.conflicts, &meta.id, &meta.version))
                    .then_some(other)
                }) {
                    issues.push(format!("与补丁「{}」冲突", other.id));
                }
            }
            if !issues.is_empty() {
                removed = Some((position, issues));
                break;
            }
        }
        let Some((position, issues)) = removed else {
            break;
        };
        let index = included.remove(position);
        let meta = &entries[index].0;
        skipped.push(SkippedPatch {
            id: meta.id.clone(),
            issues,
        });
    }
    let metas = included
        .into_iter()
        .map(|index| entries[index].0.clone())
        .collect();
    (metas, skipped)
}

/// 冲突声明里是否有针对指定补丁版本的一项。
fn conflict_targets_patch(conflicts: &[PatchRequirement], id: &str, version: &str) -> bool {
    conflicts.iter().any(|conflict| match conflict {
        PatchRequirement::Patch(reference) => {
            reference.id.eq_ignore_ascii_case(id)
                && reference
                    .version
                    .as_ref()
                    .is_none_or(|constraint| constraint.matches(version))
        }
        PatchRequirement::Minecraft(_) | PatchRequirement::Library(_) => false,
    })
}

/// 规划 / 校验阶段使用的补丁元数据。
#[derive(Debug, Clone)]
pub(crate) struct PatchMeta {
    pub id: String,
    pub name: String,
    pub version: String,
    /// 适用性校验用的依赖声明；内置补丁保留宽适用性要求。
    pub requires: Vec<PatchRequirement>,
    /// 写入 / 复用 patch 时使用的具体依赖。
    pub patch_requires: Vec<PatchRequirement>,
    pub conflicts: Vec<PatchRequirement>,
}

impl PatchMeta {
    pub(crate) fn loader(
        kind: LoaderKind,
        request_version: &str,
        mc_version: &str,
        has_forge: bool,
    ) -> Self {
        let patch_requires = match kind {
            LoaderKind::OptiFine => optifine_patch_requirements(mc_version, has_forge),
            _ => kind.patch_requirements(mc_version),
        };
        let conflicts = match kind {
            LoaderKind::OptiFine => optifine_conflicts(has_forge),
            _ => kind.patch_conflicts(),
        };
        Self {
            id: kind.as_str().to_string(),
            name: kind.display_name().to_string(),
            version: loader_patch_version(kind, mc_version, request_version),
            patch_requires,
            requires: kind.applicability_requirements(has_forge),
            conflicts,
        }
    }

    pub(crate) fn builtin_for_base(patch: &'static BuiltinPatch, base: &VersionJson) -> Self {
        Self {
            id: patch.id.to_string(),
            name: patch.name.to_string(),
            version: patch.version.to_string(),
            requires: patch.requirements(),
            patch_requires: patch.generated_requirements(base),
            conflicts: patch.conflicts(),
        }
    }

    pub(crate) fn from_patch(patch: &VersionJsonPatch) -> Self {
        let requires = patch.requires.clone();
        Self {
            id: patch.id.clone(),
            name: patch.name.clone(),
            version: patch.version.clone(),
            patch_requires: requires.clone(),
            requires,
            conflicts: patch.conflicts.clone(),
        }
    }

    pub(crate) fn view(&self) -> PatchDependencyView<'_> {
        PatchDependencyView {
            id: &self.id,
            name: &self.name,
            version: &self.version,
            requires: &self.requires,
            conflicts: &self.conflicts,
        }
    }
}

/// 校验一组补丁元数据是否满足依赖与冲突，并返回满足依赖的排序。
pub(crate) fn validate_patch_metas(
    base: &VersionJson,
    metas: &[PatchMeta],
) -> Result<Vec<usize>, Vec<String>> {
    let views: Vec<PatchDependencyView<'_>> = metas.iter().map(PatchMeta::view).collect();
    dmcl_mcpatch::check_and_order_patches(base, &views)
}

pub(crate) fn issues_to_error(issues: Vec<String>) -> anyhow::Error {
    anyhow!("补丁依赖检查未通过：{}", issues.join("；"))
}

impl fmt::Debug for BuiltinPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuiltinPatch")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

static BUILTIN_PATCHES: [BuiltinPatch; 1] = [lwjgl2_ime_fix::BUILTIN_PATCH];

/// 全部内置补丁（也是默认的显示顺序）。
pub fn builtin_patches() -> &'static [BuiltinPatch] {
    &BUILTIN_PATCHES
}

/// 按稳定 `id` 查找内置补丁（大小写不敏感）。
pub fn builtin_patch(id: &str) -> Option<&'static BuiltinPatch> {
    builtin_patches()
        .iter()
        .find(|patch| patch.id.eq_ignore_ascii_case(id))
}

/// patch id 是否与加载器或内置补丁冲突（大小写不敏感）。
pub fn is_reserved_patch_id(id: &str) -> bool {
    crate::spec::LoaderKind::from_patch_id(id).is_some() || builtin_patch(id).is_some()
}

/// 按 Minecraft 版本的发布时间返回默认启用的内置补丁。
///
/// 这里只预筛选依赖里由发布时间决定的部分；libraries 等依赖在安装图拿到原版版本 JSON
/// 后统一校验，不满足的默认补丁会被跳过。
pub fn default_builtin_patches(release_time: &str) -> Vec<&'static BuiltinPatch> {
    builtin_patches()
        .iter()
        .filter(|patch| {
            patch.default_enabled && release_requirements_match(&patch.requirements(), release_time)
        })
        .collect()
}

/// 把内置补丁任务统一包成返回可选 patch 的版本。
///
/// `optional` 只在安装流程默认启用内置补丁时为真：任务失败且不是用户取消时记录日志并
/// 返回 `None`，让安装跳过这个补丁继续。显式启用或更新流程手动启用的补丁失败照常报错。
pub(crate) fn builtin_task(
    patch: &'static BuiltinPatch,
    context: BuiltinPatchContext,
    optional: bool,
    scope: InstallPatchScope,
) -> Box<dyn Task<Arc<ResolvedVersion>, Option<VersionJsonPatch>>> {
    let inner: Arc<dyn Task<Arc<ResolvedVersion>, VersionJsonPatch>> = (patch.task)(context).into();
    let name = patch.name;
    Box::new(task_fn(
        move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
            let inner = Arc::clone(&inner);
            let scope = scope.clone();
            async move {
                if optional {
                    let entries = scope.entries(&version.json);
                    let (_, skipped) = select_patches(&version.json, &entries);
                    if let Some(skip) = skipped
                        .iter()
                        .find(|skip| skip.id.eq_ignore_ascii_case(patch.id))
                    {
                        ctx.check_cancelled()?;
                        ctx.log(format!(
                            "内置补丁「{name}」不适用于当前版本，已跳过：{}",
                            skip.issues.join("；")
                        ));
                        return Ok(None);
                    }
                }
                match inner.run(version, ctx.clone()).await {
                    Ok(patch) => Ok(Some(patch)),
                    Err(err) => {
                        if !optional {
                            return Err(err);
                        }
                        ctx.check_cancelled()?;
                        ctx.log(format!("内置补丁「{name}」安装失败，已跳过：{err:#}"));
                        Ok(None)
                    }
                }
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_game::GameFilesOptions;
    use dmcl_game::VersionRef;
    use dmcl_java::{JavaOption, JreAutoInstall};
    use dmcl_mcmeta::os::Arch;
    use dmcl_mcmeta::source::official_source;
    use dmcl_task::TaskGraphBuilder;
    use std::path::PathBuf;

    fn context() -> BuiltinPatchContext {
        let root = std::env::temp_dir().join(format!("dmcl-patch-test-{}", std::process::id()));
        let java = Arc::new(JavaOption {
            path: PathBuf::from("/nonexistent/java"),
            major: 17,
            arch: Arch::X86_64,
        });
        let options = Arc::new(InstallOptions::new(
            &root,
            GameFilesOptions::new(official_source()),
            java,
            JreAutoInstall::new(root.join("runtime")),
        ));
        let downloads = options
            .game
            .download_context(dmcl_task::ProgressHandle::new());
        BuiltinPatchContext { options, downloads }
    }

    fn failing_task(_: BuiltinPatchContext) -> BuiltinPatchTask {
        Box::new(task_fn(
            |_version: Arc<ResolvedVersion>, _ctx: TaskContext| async move {
                Err(anyhow::anyhow!("安装失败"))
            },
        ))
    }

    static FAILING_PATCH: BuiltinPatch = BuiltinPatch {
        id: "failing",
        name: "Failing",
        description: "",
        version: "1",
        default_enabled: true,
        requires: no_requirements,
        conflicts: no_requirements,
        concrete_requires: None,
        task: failing_task,
    };

    fn no_requirements() -> Vec<PatchRequirement> {
        Vec::new()
    }

    async fn run_failing(optional: bool) -> anyhow::Result<Arc<Option<VersionJsonPatch>>> {
        let scope = InstallPatchScope {
            mc_version: "1.20.1".to_string(),
            loaders: Vec::new(),
            builtins: vec![BuiltinPatchRequest {
                patch: &FAILING_PATCH,
                optional,
            }],
        };
        let task = builtin_task(&FAILING_PATCH, context(), optional, scope);
        let mut builder = TaskGraphBuilder::new("测试");
        let step = builder.step("安装");
        let base = builder.add(
            step,
            "准备",
            (),
            task_fn(|_: (), _ctx| async move {
                Ok(ResolvedVersion {
                    reference: VersionRef::new("/tmp", "test"),
                    json: Default::default(),
                    history: None,
                    history_error: None,
                })
            }),
        );
        let sink = builder.add(step, "安装", base, task);
        builder.build(sink).unwrap().run(|_| {}).await
    }

    fn meta(
        id: &str,
        requires: Vec<PatchRequirement>,
        conflicts: Vec<PatchRequirement>,
    ) -> PatchMeta {
        PatchMeta {
            id: id.to_string(),
            name: id.to_string(),
            version: "1".to_string(),
            requires: requires.clone(),
            patch_requires: requires,
            conflicts,
        }
    }

    #[test]
    fn optional_patches_skip_unmet_dependencies_and_conflicts() {
        let base = VersionJson::default();
        let entries = vec![
            (meta("fabric", Vec::new(), Vec::new()), false),
            (
                meta(
                    "bad-conflict",
                    Vec::new(),
                    vec![PatchRequirement::patch("fabric", None)],
                ),
                true,
            ),
            (
                meta(
                    "needs-forge",
                    vec![PatchRequirement::patch("forge", None)],
                    Vec::new(),
                ),
                true,
            ),
            (meta("fits", Vec::new(), Vec::new()), true),
            (
                meta(
                    "blocker",
                    Vec::new(),
                    vec![PatchRequirement::patch("blocked", None)],
                ),
                false,
            ),
            (meta("blocked", Vec::new(), Vec::new()), true),
        ];
        let (included, skipped) = select_patches(&base, &entries);
        let included_ids: Vec<&str> = included.iter().map(|meta| meta.id.as_str()).collect();
        assert_eq!(included_ids, ["fabric", "fits", "blocker"]);
        let skipped_ids: Vec<&str> = skipped.iter().map(|patch| patch.id.as_str()).collect();
        assert_eq!(skipped_ids, ["bad-conflict", "needs-forge", "blocked"]);
        assert!(skipped.iter().all(|patch| !patch.issues.is_empty()));
    }

    #[tokio::test]
    async fn optional_task_degrades_to_none_on_failure() {
        let result = run_failing(true).await.unwrap();
        assert!(result.is_none());
    }

    #[tokio::test]
    async fn required_task_propagates_failure() {
        assert!(run_failing(false).await.is_err());
    }
}
