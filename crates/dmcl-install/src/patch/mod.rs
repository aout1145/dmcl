//! 内置补丁：不由加载器产出、由启动器内置的版本改动。
//!
//! 每个内置补丁有稳定的 `id`、用户可读的名称与说明，以及一个返回安装 `Task` 的函数；
//! 启用时由安装 / 更新流程调用该函数拿到任务并放进任务图。任务接收原版版本，产出要
//! 应用的 [`VersionJsonPatch`]；下载库、运行安装器等副作用都由任务自己完成。

use std::fmt;
use std::sync::Arc;

use dmcl_download::DownloadContext;
use dmcl_game::ResolvedVersion;
use dmcl_mcmeta::vanilla::VersionJson;
use dmcl_mcpatch::VersionJsonPatch;
use dmcl_task::{task_fn, Task, TaskContext};

use crate::options::InstallOptions;

pub mod lwjgl2_ime_fix;

/// 内置补丁的安装任务。输入是解析后的原版版本，输出是它产出的 patch。
pub type BuiltinPatchTask = Box<dyn Task<Arc<ResolvedVersion>, VersionJsonPatch>>;

/// 创建内置补丁任务的上下文。
pub struct BuiltinPatchContext {
    pub options: Arc<InstallOptions>,
    pub downloads: Arc<DownloadContext>,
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
    /// 按发布时间粗略判断是否可用。
    pub available_on: fn(&str) -> bool,
    /// 按原版版本 JSON 精确判断是否适用。
    pub applies: fn(&VersionJson) -> bool,
    /// 返回安装该补丁的任务。
    pub task: fn(BuiltinPatchContext) -> BuiltinPatchTask,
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
pub fn default_builtin_patches(release_time: &str) -> Vec<&'static BuiltinPatch> {
    builtin_patches()
        .iter()
        .filter(|patch| patch.default_enabled && (patch.available_on)(release_time))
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
) -> Box<dyn Task<Arc<ResolvedVersion>, Option<VersionJsonPatch>>> {
    let inner: Arc<dyn Task<Arc<ResolvedVersion>, VersionJsonPatch>> = (patch.task)(context).into();
    let name = patch.name;
    Box::new(task_fn(
        move |version: Arc<ResolvedVersion>, ctx: TaskContext| {
            let inner = Arc::clone(&inner);
            async move {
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
        available_on: |_| true,
        applies: |_| true,
        task: failing_task,
    };

    async fn run_failing(optional: bool) -> anyhow::Result<Arc<Option<VersionJsonPatch>>> {
        let task = builtin_task(&FAILING_PATCH, context(), optional);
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
                    patches: Vec::new(),
                })
            }),
        );
        let sink = builder.add(step, "安装", base, task);
        builder.build(sink).unwrap().run(|_| {}).await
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
