//! 本地内容升级的界面与任务编排：并行检查各候选、确认对话框与下载条目构造。
//!
//! 候选检查与升级计划本身在 `dmcl-content::upgrade`；这里把每个候选放进独立任务节点并行
//! 执行，汇总后弹出确认框，再把确认的计划转成下载任务。下载成功后由页面移除旧文件。

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Result, anyhow, bail};
use dmcl_content::upgrade::{
    CandidateCheck, UpgradeCandidate, UpgradeCheck, UpgradePlan, check_candidate,
    check_candidate_with_latest, is_same_version, plan_upgrades, version_label,
};
use dmcl_content::{
    ContentType, IdentifiedVersion, InstalledIndex, ProjectRef, ProjectSummary, Providers,
    VersionSummary, latest_compatible_version,
};
use dmcl_download::DownloadItem;
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version};
use dmcl_mirror::Source;
use dmcl_task::{Cancelled, TaskGraph, TaskGraphBuilder, task_fn};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::{content_icon_name, download_item};
use crate::gui::gtk4::widgets::online_icon::{IconCache, OnlineIcon, spawn_icon_load};
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

/// 并行检查时带出的实例上下文。
#[derive(Debug, Clone)]
pub(crate) struct CheckContext {
    pub(crate) game_version: Option<String>,
    pub(crate) loader: Option<String>,
}

type ProjectSummaries = Arc<HashMap<ProjectRef, ProjectSummary>>;
type CheckNodeDeps = (Arc<CheckContext>, ProjectSummaries);
type SummaryDeps = (
    Arc<CheckContext>,
    ProjectSummaries,
    Vec<Arc<CandidateCheck>>,
);

pub(crate) struct CheckUpgradesInit {
    pub(crate) providers: Arc<Providers>,
    pub(crate) kind: ContentType,
    pub(crate) install_dir: PathBuf,
    pub(crate) installed: InstalledIndex,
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
    let provider = providers
        .get(project.provider)
        .ok_or_else(|| anyhow!("未注册内容源 {}", project.provider.display_name()))?;
    let latest = latest_compatible_version(
        provider,
        &project.id,
        detected.minecraft.as_deref(),
        loader.as_deref(),
    )
    .await?;
    let Some(latest) = latest else {
        return Ok(None);
    };
    if is_same_version(&identified, &latest) {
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
        new_version: version_label(&latest, file_name),
        current_version,
        context,
        latest,
        identified,
    }))
}

/// 构造「检查更新」任务图：先识别实例版本，再并行检查各候选，最后汇总并解析缺失依赖。
pub(crate) fn check_upgrades_task(init: CheckUpgradesInit) -> Result<TaskGraph<UpgradeCheck>> {
    let CheckUpgradesInit {
        providers,
        kind,
        install_dir,
        installed,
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
                    summaries = providers.projects(&refs) => summaries,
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
        let task_install_dir = install_dir.clone();
        let task_permits = Arc::clone(&permits);
        let task_candidate = candidate;
        checks.push(builder.add(
            step,
            node_name,
            (context_handle.clone(), summary_handle.clone()),
            task_fn(move |(context, summaries): CheckNodeDeps, task_ctx| {
                let providers = Arc::clone(&task_providers);
                let install_dir = task_install_dir.clone();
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
                    let check = match cached_latest {
                        Some(latest) => tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                            check = check_candidate_with_latest(
                                &providers,
                                &install_dir,
                                candidate,
                                latest,
                            ) => check,
                        },
                        None => tokio::select! {
                            biased;
                            _ = cancel.cancelled() => return Err(anyhow::Error::new(Cancelled)),
                            check = check_candidate(
                                &providers,
                                &install_dir,
                                candidate,
                                game_version.as_deref(),
                                loader.as_deref(),
                            ) => check,
                        },
                    };
                    Ok(check)
                }
            }),
        ));
    }

    let done = builder.add(
        step,
        "解析升级依赖",
        (context_handle, summary_handle, checks),
        task_fn(
            move |(context, _summaries, checks): SummaryDeps, task_ctx| {
                let providers = Arc::clone(&providers);
                let installed = installed.clone();
                async move {
                    let cancel = task_ctx.cancel_handle();
                    let outcomes = checks.into_iter().map(|check| (*check).clone()).collect();
                    tokio::select! {
                        biased;
                        _ = cancel.cancelled() => Err(anyhow::Error::new(Cancelled)),
                        check = plan_upgrades(
                            &providers,
                            &installed,
                            context.game_version.as_deref(),
                            context.loader.as_deref(),
                            outcomes,
                            concurrency,
                        ) => Ok(check),
                    }
                }
            },
        ),
    );
    builder
        .build(done)
        .map_err(|err| anyhow!("构造检查更新任务失败：{err}"))
}

/// 把升级计划转成下载条目：根项目替换原文件（禁用项保留 `.disabled`），依赖落到内容目录。
pub(crate) fn download_items(
    plan: &UpgradePlan,
    targets: Vec<PathBuf>,
    source: &Source,
    curseforge_api_key: Option<&str>,
) -> Result<Vec<DownloadItem>> {
    if targets.len() != plan.pending.len() {
        bail!("升级目标数量与待下载项不一致");
    }
    let mut out = Vec::with_capacity(targets.len());
    for (item, save_to) in plan.pending.iter().zip(targets) {
        out.push(download_item(item, save_to, source, curseforge_api_key)?);
    }
    Ok(out)
}

fn dialog_items(plan: &UpgradePlan, kind: ContentType) -> Vec<UpgradeDialogItem> {
    let roots: HashSet<&ProjectRef> = plan.roots.iter().map(|root| &root.project).collect();
    let mut out = Vec::new();
    for root in &plan.roots {
        out.push(UpgradeDialogItem {
            title: root.title.clone(),
            provider: root.project.provider.display_name(),
            subtitle: format!("{} → {}", root.current_version, root.new_version),
            icon_url: root.summary.icon_url.clone(),
            icon_name: content_icon_name(kind),
            dependency: false,
        });
    }
    for item in &plan.pending {
        if roots.contains(&item.summary.project) {
            continue;
        }
        let fallback = item
            .version
            .primary_file()
            .map(|file| file.filename.as_str())
            .unwrap_or("");
        let version = version_label(&item.version, fallback);
        out.push(UpgradeDialogItem {
            title: item.summary.name.clone(),
            provider: item.summary.project.provider.display_name(),
            subtitle: version,
            icon_url: item.summary.icon_url.clone(),
            icon_name: content_icon_name(kind),
            dependency: true,
        });
    }
    out
}

#[derive(Debug, Clone)]
struct UpgradeDialogItem {
    title: String,
    provider: &'static str,
    subtitle: String,
    icon_url: Option<String>,
    icon_name: &'static str,
    dependency: bool,
}

pub(crate) struct UpgradeDialogInit {
    pub(crate) window: gtk::Window,
    pub(crate) plan: UpgradePlan,
    pub(crate) kind: ContentType,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum UpgradeDialogOut {
    Confirmed,
    Closed,
}

#[derive(Debug)]
pub(crate) enum UpgradeDialogMsg {
    Confirm,
    Cancel,
    Closed,
}

/// 升级确认对话框：列出将要替换的根项目版本与一并补齐的依赖。
pub(crate) struct UpgradeDialog {
    dialog: adw::Dialog,
    rows: FactoryVecDeque<UpgradeDialogRow>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for UpgradeDialog {
    type Init = UpgradeDialogInit;
    type Input = UpgradeDialogMsg;
    type Output = UpgradeDialogOut;

    view! {
        adw::Dialog {
            set_title: "确认升级",
            set_content_width: 640,
            set_content_height: 520,
            connect_closed[sender] => move |_| {
                sender.input(UpgradeDialogMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::Box {
                    set_orientation: gtk::Orientation::Vertical,
                    set_vexpand: true,

                    gtk::ScrolledWindow {
                        set_vexpand: true,
                        set_hscrollbar_policy: gtk::PolicyType::Never,

                        #[local_ref]
                        rows_group -> adw::PreferencesGroup {
                            set_margin_top: DIALOG_VERTICAL_PADDING,
                            set_margin_bottom: DIALOG_VERTICAL_PADDING,
                            set_margin_start: DIALOG_HORIZONTAL_PADDING,
                            set_margin_end: DIALOG_HORIZONTAL_PADDING,
                        },
                    },

                    gtk::Box {
                        set_orientation: gtk::Orientation::Horizontal,
                        set_spacing: 8,
                        set_halign: gtk::Align::End,
                        set_margin_top: 6,
                        set_margin_bottom: DIALOG_VERTICAL_PADDING,
                        set_margin_end: DIALOG_HORIZONTAL_PADDING,

                        gtk::Button::with_label("取消") {
                            connect_clicked[sender] => move |_| {
                                sender.input(UpgradeDialogMsg::Cancel);
                            },
                        },

                        gtk::Button::with_label("升级") {
                            add_css_class: "suggested-action",
                            connect_clicked[sender] => move |_| {
                                sender.input(UpgradeDialogMsg::Confirm);
                            },
                        },
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let UpgradeDialogInit {
            window,
            plan,
            kind,
            source,
            icons,
        } = init;
        let mut rows: FactoryVecDeque<UpgradeDialogRow> = FactoryVecDeque::builder()
            .launch(adw::PreferencesGroup::builder().build())
            .detach();
        {
            let mut guard = rows.guard();
            for item in dialog_items(&plan, kind) {
                guard.push_back((item, source.clone(), Arc::clone(&icons)));
            }
        }
        let model = Self {
            dialog: root.clone(),
            rows,
        };
        let rows_group = model.rows.widget();
        let widgets = view_output!();
        let dialog = root;
        glib::idle_add_local_once(move || dialog.present(Some(&window)));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            UpgradeDialogMsg::Confirm => {
                let _ = sender.output(UpgradeDialogOut::Confirmed);
                self.dialog.close();
            }
            UpgradeDialogMsg::Cancel => {
                self.dialog.close();
            }
            UpgradeDialogMsg::Closed => {
                let _ = sender.output(UpgradeDialogOut::Closed);
            }
        }
    }
}

#[derive(Debug)]
enum UpgradeDialogRowMsg {
    Icon(Option<gtk::gdk::Texture>),
}

struct UpgradeDialogRow {
    title: String,
    subtitle: String,
    dependency: bool,
    icon: OnlineIcon,
    icon_url: Option<String>,
    source: Source,
    icons: IconCache,
}

#[relm4::factory]
impl FactoryComponent for UpgradeDialogRow {
    type Init = (UpgradeDialogItem, Source, IconCache);
    type Input = UpgradeDialogRowMsg;
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: true,
            set_title: &self.title,
            set_title_lines: 1,
            set_subtitle: &self.subtitle,
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Label {
                set_label: "新增依赖",
                add_css_class: "dmcl-content-badge",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
                set_visible: self.dependency,
            },
        }
    }

    fn init_model(
        (item, source, icons): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let title = glib::markup_escape_text(&item.title);
        let provider = glib::markup_escape_text(item.provider);
        let subtitle = glib::markup_escape_text(&item.subtitle);
        Self {
            title: format!("{title} <span size=\"small\" alpha=\"60%\">{provider}</span>"),
            subtitle: subtitle.to_string(),
            dependency: item.dependency,
            icon: OnlineIcon::new(40, 40, item.icon_name, 28),
            source,
            icons,
            icon_url: item.icon_url,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon.widget().clone();
        if let Some(url) = self.icon_url.clone() {
            let source = self.source.clone();
            let icons = Arc::clone(&self.icons);
            spawn_icon_load(source, icons, url, move |icon| {
                let _ = sender.input_sender().send(UpgradeDialogRowMsg::Icon(icon));
            });
        }
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, _sender: FactorySender<Self>) {
        match message {
            UpgradeDialogRowMsg::Icon(icon) => self.icon.set_icon(icon.as_ref()),
        }
    }
}

#[cfg(test)]
mod tests {
    use dmcl_content::{
        Channel, PackageFile, ProjectSummary, ProviderId, ResolvedContent, UpgradeRoot,
        VersionSummary,
    };
    use time::OffsetDateTime;

    use super::*;

    fn summary(id: &str) -> ProjectSummary {
        ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, id),
            slug: id.to_string(),
            page_url: String::new(),
            name: format!("Project {id}"),
            description: String::new(),
            categories: Vec::new(),
            loaders: Vec::new(),
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        }
    }

    fn version(project: &str, filename: &str) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, project),
            id: "v".to_string(),
            version: Some("2.0".to_string()),
            display_name: "Version 2.0".to_string(),
            channel: Channel::Release,
            published: OffsetDateTime::UNIX_EPOCH,
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: vec![PackageFile {
                filename: filename.to_string(),
                url: Some(format!("https://example.com/{filename}")),
                primary: true,
                size: 1,
                sha1: None,
                sha512: None,
            }],
        }
    }

    fn resolved(project: &str, filename: &str) -> ResolvedContent {
        ResolvedContent {
            summary: summary(project),
            version: version(project, filename),
        }
    }

    #[test]
    fn download_items_use_plan_targets() {
        let install_dir = std::env::temp_dir().join("dmcl-upgrade-download-test");
        let root_path = install_dir.join("a-2.0.jar.disabled");
        let plan = UpgradePlan {
            roots: vec![UpgradeRoot {
                project: ProjectRef::new(ProviderId::Modrinth, "a"),
                title: "Project a".to_string(),
                current_version: "1.0".to_string(),
                new_version: "2.0".to_string(),
                summary: summary("a"),
                old_path: install_dir.join("a-1.0.jar.disabled"),
                new_path: root_path.clone(),
            }],
            pending: vec![resolved("a", "a-2.0.jar"), resolved("dep", "dep-1.0.jar")],
        };
        let source = Source::new(
            dmcl_mirror::FetchOptions::default(),
            dmcl_mirror::MirrorSet::new(Vec::new()),
            dmcl_mirror::MirrorPolicy::OfficialFirst,
        );

        let targets = plan.download_targets(&install_dir).unwrap();
        let items = download_items(&plan, targets, &source, None).unwrap();

        assert_eq!(items[0].save_to, root_path);
        assert_eq!(items[1].save_to, install_dir.join("dep-1.0.jar"));
    }
}
