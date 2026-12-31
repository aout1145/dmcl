//! 升级任务图与详情窗口的更新检查。

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow};
use dmcl_content::{
    CandidateCheck, ContentType, IdentifiedVersion, ProjectRef, ProjectSummary, Providers,
    UpgradeCandidate, UpgradeCheck, UpgradeContext, VersionSummary, check_candidate,
    collect_upgrades,
};
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version};
use dmcl_task::{Cancelled, TaskGraph, TaskGraphBuilder, task_fn};

#[derive(Debug, Clone)]
pub(crate) struct CheckContext {
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
}

type ProjectSummaries = Arc<HashMap<ProjectRef, ProjectSummary>>;
type CheckNodeDeps = (Arc<CheckContext>, ProjectSummaries);
type SummaryDeps = (Arc<CheckContext>, Vec<Arc<CandidateCheck>>);

pub(crate) struct CheckUpgradesInit {
    pub(crate) providers: Arc<Providers>,
    pub(crate) kind: ContentType,
    pub(crate) candidates: Vec<UpgradeCandidate>,
    pub(crate) reference: VersionRef,
    pub(crate) task_name: String,
    pub(crate) concurrency: usize,
    /// 详情窗口已经查到的更新结果，命中时复用，避免重复请求版本列表。
    pub(crate) cached_update: Option<AvailableUpdate>,
}

fn loader_provider_id(kind: DetectedLoaderKind) -> Option<&'static str> {
    match kind {
        DetectedLoaderKind::Fabric => Some("fabric"),
        DetectedLoaderKind::Forge => Some("forge"),
        DetectedLoaderKind::NeoForge => Some("neoforge"),
        DetectedLoaderKind::OptiFine => None,
    }
}

/// 详情窗口静默检测到的可用更新。
#[derive(Debug, Clone)]
pub(crate) struct AvailableUpdate {
    pub(crate) current_version: String,
    pub(crate) new_version: String,
    pub(crate) context: CheckContext,
    pub(crate) latest: VersionSummary,
    pub(crate) identified: IdentifiedVersion,
}

/// 只查最新兼容版本，判断详情窗口里的内容是否有更新。
pub(crate) async fn check_available_update(
    providers: &Providers,
    kind: ContentType,
    reference: VersionRef,
    identified: IdentifiedVersion,
) -> Result<Option<AvailableUpdate>> {
    let detected = detect_version(&reference)
        .await
        .map_err(|err| anyhow!("无法识别实例版本：{err:#}"))?;
    let loader = if kind == ContentType::Mod {
        detected
            .loaders
            .iter()
            .find_map(|loader| loader_provider_id(loader.kind))
            .map(str::to_string)
    } else {
        None
    };
    let project = identified.project.clone();
    let latest = providers
        .latest_version(&project, detected.minecraft.as_deref(), loader.as_deref())
        .await
        .with_context(|| format!("获取项目 {} 的版本列表失败", project.id))?;
    let Some(latest) = latest else {
        return Ok(None);
    };
    if identified.matches(&latest) {
        return Ok(None);
    }
    let file_name = latest
        .primary_file()
        .map(|file| file.filename.as_str())
        .unwrap_or("");
    let current_version = identified
        .version
        .clone()
        .unwrap_or_else(|| "未知版本".to_string());
    let context = CheckContext {
        game_version: detected.minecraft,
        loader,
    };
    Ok(Some(AvailableUpdate {
        new_version: latest.label(file_name),
        current_version,
        context,
        latest,
        identified,
    }))
}

/// 构造「检查更新」任务图：识别实例版本，并行检查各候选的最新兼容版本并汇总根候选。
pub(crate) fn check_upgrades_task(init: CheckUpgradesInit) -> Result<TaskGraph<UpgradeCheck>> {
    let CheckUpgradesInit {
        providers,
        kind,
        candidates,
        reference,
        task_name,
        concurrency,
        cached_update,
    } = init;
    let mut builder = TaskGraphBuilder::new(task_name);
    let step = builder.step("检查更新");
    let cached_context = cached_update.as_ref().map(|update| update.context.clone());
    let context_handle = builder.add(
        step,
        "识别实例版本",
        (),
        task_fn(move |_unit: (), task_ctx| {
            let cached_context = cached_context.clone();
            let reference = reference.clone();
            async move {
                if let Some(context) = cached_context {
                    return Ok(context);
                }
                let cancel = task_ctx.cancel_handle();
                let detected = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                    detected = detect_version(&reference) => detected
                        .map_err(|err| anyhow!("无法识别实例版本：{err:#}"))?,
                };
                let loader = if kind == ContentType::Mod {
                    detected
                        .loaders
                        .iter()
                        .find_map(|loader| loader_provider_id(loader.kind))
                        .map(str::to_string)
                } else {
                    None
                };
                Ok(CheckContext {
                    game_version: detected.minecraft,
                    loader,
                })
            }
        }),
    );

    let mut missing_summaries: Vec<ProjectRef> = Vec::new();
    for candidate in &candidates {
        let project = &candidate.identified.project;
        let has_summary = candidate
            .summary
            .as_ref()
            .is_some_and(|summary| &summary.project == project);
        if !has_summary && !missing_summaries.contains(project) {
            missing_summaries.push(project.clone());
        }
    }
    let summary_providers = Arc::clone(&providers);
    let summary_handle = builder.add(
        step,
        "获取项目信息",
        (),
        task_fn(move |_unit: (), task_ctx| {
            let providers = Arc::clone(&summary_providers);
            let refs = missing_summaries.clone();
            async move {
                let cancel = task_ctx.cancel_handle();
                let summaries = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                    summaries = providers.projects(&refs) => summaries?,
                };
                Ok::<_, anyhow::Error>(summaries)
            }
        }),
    );

    let permits = Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    let mut checks = Vec::with_capacity(candidates.len());
    for candidate in candidates {
        let node_name = format!("检查 {}", candidate.display_title());
        let cached_latest = cached_update
            .as_ref()
            .filter(|update| update.identified == candidate.identified)
            .map(|update| update.latest.clone());
        let task_providers = Arc::clone(&providers);
        let task_permits = Arc::clone(&permits);
        let task_candidate = candidate;
        checks.push(builder.add(
            step,
            node_name,
            (context_handle.clone(), summary_handle.clone()),
            task_fn(move |(context, summaries): CheckNodeDeps, task_ctx| {
                let providers = Arc::clone(&task_providers);
                let permits = Arc::clone(&task_permits);
                let cached_latest = cached_latest.clone();
                let mut candidate = task_candidate.clone();
                if candidate
                    .summary
                    .as_ref()
                    .is_none_or(|summary| summary.project != candidate.identified.project)
                {
                    candidate.summary = summaries.get(&candidate.identified.project).cloned();
                }
                let game_version = context.game_version.clone();
                let loader = context.loader.clone();
                async move {
                    let cancel = task_ctx.cancel_handle();
                    let _permit = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                        permit = permits.acquire_owned() => permit
                            .map_err(|_| anyhow!("检查更新已取消"))?,
                    };
                    let check_context = UpgradeContext {
                        providers: &providers,
                        game_version: game_version.as_deref(),
                        loader: loader.as_deref(),
                    };
                    let check = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                        check = check_candidate(&check_context, candidate, cached_latest) => check,
                    };
                    Ok(check)
                }
            }),
        ));
    }

    let done_providers = Arc::clone(&providers);
    let done = builder.add(
        step,
        "汇总检查结果",
        (context_handle, checks),
        task_fn(move |(check_context, checks): SummaryDeps, task_ctx| {
            let providers = Arc::clone(&done_providers);
            async move {
                let cancel = task_ctx.cancel_handle();
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(anyhow::Error::new(Cancelled)),
                    check = async {
                        let outcomes = checks.into_iter().map(|check| (*check).clone()).collect();
                        let upgrade_context = UpgradeContext {
                            providers: &providers,
                            game_version: check_context.game_version.as_deref(),
                            loader: check_context.loader.as_deref(),
                        };
                        Ok(collect_upgrades(outcomes, &upgrade_context))
                    } => check,
                }
            }
        }),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造检查更新任务失败：{err}"))
}
