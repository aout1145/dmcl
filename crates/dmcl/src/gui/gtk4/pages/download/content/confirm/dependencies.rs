//! 依赖项展示行与依赖信息取数。

use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use std::collections::{HashMap, HashSet};

use dmcl_content::{ProjectRef, ProjectSummary, ProjectVersion, Providers, Relation, RelationKind};
use dmcl_mirror::Source;

use super::super::icon::{RemoteIcon, RemoteIconInit};
use crate::gui::gtk4::widgets::online_icon::IconCache;

#[derive(Debug, Clone, Copy)]
pub(super) enum DependencyRowAction {
    Add(usize),
    Remove(usize),
}

/// 依赖项行的操作回调。
#[derive(Debug)]
pub(crate) enum DependencyRowOut {
    Include(usize),
    Exclude(usize),
}

pub(crate) struct DependencyRowInit {
    pub(super) item: DependencyItem,
    pub(super) action: Option<DependencyRowAction>,
    pub(super) source: Source,
    pub(super) icons: IconCache,
}

#[derive(Debug)]
pub(crate) enum DependencyRowMsg {
    Open,
    ToggleAction,
}

/// 一条依赖项行。
pub(super) struct DependencyRow {
    name: String,
    version: Option<String>,
    url: Option<String>,
    action: Option<DependencyRowAction>,
    icon: Controller<RemoteIcon>,
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for DependencyRow {
    type Init = DependencyRowInit;
    type Input = DependencyRowMsg;
    type Output = DependencyRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_use_markup: false,
            set_activatable: self.url.is_some(),
            set_title: &self.name,
            set_subtitle: self.version.as_deref().unwrap_or_default(),
            set_subtitle_lines: 1,

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Button {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                #[watch]
                set_icon_name: self.action_icon_name(),
                #[watch]
                set_tooltip_text: Some(self.action_tooltip()),
                #[watch]
                set_visible: self.action.is_some(),
                connect_clicked[sender] => move |_| {
                    sender.input(DependencyRowMsg::ToggleAction);
                },
            },

            connect_activated[sender] => move |_| {
                sender.input(DependencyRowMsg::Open);
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 32,
                icon_size: 32,
                fallback_icon: init.item.icon_name,
                fallback_pixel_size: 24,
                source: init.source,
                icons: init.icons,
                url: init.item.icon_url,
            })
            .detach();
        Self {
            name: init.item.name,
            version: init.item.version,
            url: init.item.url,
            action: init.action,
            icon,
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
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            DependencyRowMsg::Open => {
                if let Some(url) = &self.url {
                    super::open_uri(url);
                }
            }
            DependencyRowMsg::ToggleAction => match self.action {
                Some(DependencyRowAction::Add(index)) => {
                    let _ = sender.output(DependencyRowOut::Include(index));
                }
                Some(DependencyRowAction::Remove(index)) => {
                    let _ = sender.output(DependencyRowOut::Exclude(index));
                }
                None => {}
            },
        }
    }
}

impl DependencyRow {
    fn action_icon_name(&self) -> &'static str {
        match self.action {
            Some(DependencyRowAction::Add(_)) => "list-add-symbolic",
            Some(DependencyRowAction::Remove(_)) => "list-remove-symbolic",
            None => "",
        }
    }

    fn action_tooltip(&self) -> &'static str {
        match self.action {
            Some(DependencyRowAction::Add(_)) => "一并安装",
            Some(DependencyRowAction::Remove(_)) => "恢复为可选",
            None => "",
        }
    }
}

/// 一条依赖项的展示数据。
#[derive(Debug, Clone)]
pub(crate) struct DependencyItem {
    name: String,
    version: Option<String>,
    icon_url: Option<String>,
    icon_name: &'static str,
    url: Option<String>,
}

pub(crate) type LoadedDependencies = (
    ProjectVersion,
    Vec<DependencyItem>,
    Vec<(DependencyItem, Relation)>,
);

pub(super) async fn fetch_dependencies(
    providers: &Providers,
    summary: &ProjectSummary,
    version_id: &str,
    concurrency: usize,
) -> Result<LoadedDependencies, String> {
    let version = providers
        .version(&summary.project, version_id)
        .await
        .map_err(|err| format!("获取版本信息失败：{err:#}"))?;
    let (required_relations, optional_relations) = select_display_relations(&version.relations);
    let refs: Vec<ProjectRef> = required_relations
        .iter()
        .chain(&optional_relations)
        .map(|relation| relation.project.clone())
        .collect();

    // 项目摘要与钉住版本的详情互不依赖，并发取回，避免按依赖数量串行等待；
    // 钉住版本详情与依赖解析共用并发上限。
    let mut pinned_tasks = tokio::task::JoinSet::new();
    let permits = Arc::new(tokio::sync::Semaphore::new(concurrency.max(1)));
    for relation in required_relations.iter().chain(&optional_relations) {
        let Some(pinned) = relation.version.clone() else {
            continue;
        };
        let key = (relation.project.clone(), pinned.clone());
        let providers = providers.clone();
        let permits = Arc::clone(&permits);
        pinned_tasks.spawn(async move {
            let Ok(_permit) = permits.acquire_owned().await else {
                return (key, None);
            };
            let found = providers.version(&key.0, &pinned).await.ok();
            (key, found)
        });
    }
    let projects = providers.projects(&refs).await;
    let mut pinned_versions: HashMap<(ProjectRef, String), ProjectVersion> = HashMap::new();
    while let Some(joined) = pinned_tasks.join_next().await {
        if let Ok((key, Some(version))) = joined {
            pinned_versions.insert(key, version);
        }
    }

    let required = dependency_items(
        &required_relations,
        &projects,
        &pinned_versions,
        providers,
        summary.kind,
    )
    .into_iter()
    .map(|(item, _)| item)
    .collect();
    let optional = dependency_items(
        &optional_relations,
        &projects,
        &pinned_versions,
        providers,
        summary.kind,
    );
    Ok((version, required, optional))
}

/// 需要展示的直接依赖：必须依赖优先，其次可选依赖，同项目只保留首次出现。
fn select_display_relations(relations: &[Relation]) -> (Vec<&Relation>, Vec<&Relation>) {
    let mut seen = HashSet::new();
    let mut take = |kind| {
        relations
            .iter()
            .filter(|relation| relation.kind == kind && seen.insert(relation.project.clone()))
            .collect::<Vec<_>>()
    };
    let required = take(RelationKind::Required);
    let optional = take(RelationKind::Optional);
    (required, optional)
}

fn dependency_items(
    relations: &[&Relation],
    projects: &HashMap<ProjectRef, ProjectSummary>,
    pinned_versions: &HashMap<(ProjectRef, String), ProjectVersion>,
    providers: &Providers,
    content_kind: dmcl_content::ContentType,
) -> Vec<(DependencyItem, Relation)> {
    let mut items = Vec::new();
    for relation in relations {
        let relation = *relation;
        let summary = projects.get(&relation.project);
        let name = summary
            .map(|project| project.name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| relation.project.id.clone());
        let icon_url = summary.and_then(|project| project.icon_url.clone());
        let mut version_name = None;
        let mut url = summary
            .map(|project| project.page_url.clone())
            .filter(|url| !url.is_empty());
        if let Some(pinned) = relation.version.as_deref() {
            let pinned_version =
                pinned_versions.get(&(relation.project.clone(), pinned.to_string()));
            match pinned_version {
                Some(version) => {
                    let label = if version.display_name.trim().is_empty() {
                        version.version.clone().unwrap_or_default()
                    } else {
                        version.display_name.clone()
                    };
                    if !label.trim().is_empty() {
                        version_name = Some(label);
                    }
                    if let Some(summary) = summary
                        && let Some(page) = providers.version_page_url(summary, &version.summary)
                    {
                        url = Some(page);
                    }
                }
                None => version_name = Some(pinned.to_string()),
            }
        }
        items.push((
            DependencyItem {
                name,
                version: version_name,
                icon_url,
                icon_name: super::super::content_icon_name(content_kind),
                url,
            },
            relation.clone(),
        ));
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_relations_put_required_first_and_dedup_projects() {
        let project = |id: &str| ProjectRef::new(dmcl_content::ProviderId::Modrinth, id);
        let relation = |id: &str, kind| Relation {
            project: project(id),
            version: None,
            kind,
        };
        let relations = vec![
            relation("optional-first", RelationKind::Optional),
            relation("a", RelationKind::Required),
            relation("a", RelationKind::Optional),
            relation("b", RelationKind::Optional),
            relation("b", RelationKind::Required),
            relation("bundled", RelationKind::Bundled),
        ];
        let (required, optional) = select_display_relations(&relations);
        fn ids<'a>(relations: &[&'a Relation]) -> Vec<&'a str> {
            relations
                .iter()
                .map(|relation| relation.project.id.as_str())
                .collect()
        }
        // 必须依赖优先于可选依赖，即使可选依赖在原关系中排在前面。
        assert_eq!(ids(&required), ["a", "b"]);
        assert_eq!(ids(&optional), ["optional-first"]);
    }
}
