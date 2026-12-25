//! 由统一模型派生对话框的警告与各类列表行数据。

use std::collections::HashSet;
use std::sync::Arc;

use dmcl_content::{
    ChangeAction, ChangeSession, Installed, ProjectRef, ProjectVersion, Relation, RelationKind,
};
use dmcl_mirror::Source;

use crate::gui::gtk4::widgets::online_icon::IconCache;

#[derive(Debug, Clone)]
pub(crate) enum AddRowAction {
    Dependency(Box<Relation>),
    Candidate {
        project: ProjectRef,
        version_id: String,
    },
}

pub(super) struct NodeRowInit {
    pub(super) slug: String,
    pub(super) title: String,
    pub(super) provider: String,
    pub(super) subtitle: String,
    pub(super) badge: &'static str,
    pub(super) is_dependency: bool,
    pub(super) cancel_label: &'static str,
    pub(super) icon_url: Option<String>,
    pub(super) icon_name: &'static str,
    pub(super) url: Option<String>,
    pub(super) source: Source,
    pub(super) icons: IconCache,
}

pub(super) struct AddRowInit {
    pub(super) title: String,
    pub(super) provider: String,
    pub(super) subtitle: String,
    pub(super) icon_url: Option<String>,
    pub(super) icon_name: &'static str,
    pub(super) url: Option<String>,
    pub(super) tooltip: &'static str,
    pub(super) action: Option<AddRowAction>,
    pub(super) source: Source,
    pub(super) icons: IconCache,
}

pub(super) struct RowsSnapshot {
    pub(super) warnings_text: Option<String>,
    pub(super) has_changes: bool,
    pub(super) changed: Vec<NodeRowInit>,
    pub(super) installed: Vec<AddRowInit>,
    pub(super) missing: Vec<AddRowInit>,
    pub(super) optional: Vec<AddRowInit>,
    pub(super) optional_has_unavailable: bool,
}

pub(super) fn derive_rows(
    session: &ChangeSession,
    icon_name: &'static str,
    source: &Source,
    icons: &IconCache,
) -> RowsSnapshot {
    let mut warnings = Vec::new();
    for root in &session.graph().roots {
        let node = session.graph().node(*root);
        if !session.node_compatible(&node.version) {
            warnings.push(node_display_name(session, &node.slug, &node.version));
        }
    }
    let warnings_text = (!warnings.is_empty()).then(|| warnings.join("、"));
    let has_changes = session
        .graph()
        .nodes
        .iter()
        .any(|node| session.action(node).is_some());

    let mut changed = Vec::new();
    for node in &session.graph().nodes {
        let is_root = session
            .graph()
            .find_node(&node.slug)
            .is_some_and(|id| session.graph().is_root(id));
        let Some(action) = session.action(node) else {
            continue;
        };
        changed.push(node_row_init(
            session, node, action, is_root, source, icons, icon_name,
        ));
    }

    let mut installed = Vec::new();
    let mut missing = Vec::new();
    let mut seen_relations = HashSet::new();
    for node in &session.graph().nodes {
        // 不兼容节点完全不解析依赖，也不展示其关系推导出的缺失项。
        if !session.node_compatible(&node.version) {
            continue;
        }
        for relation in node
            .version
            .relations
            .iter()
            .filter(|relation| relation.kind == RelationKind::Required)
        {
            let target_summary = session.summary_for_project(&relation.project);
            if target_summary.is_some_and(|summary| summary.slug == node.slug) {
                continue;
            }
            let slug = target_summary.map(|summary| summary.slug.clone());
            if let Some(slug) = slug.as_deref()
                && session.graph().find_node(slug).is_some()
            {
                continue;
            }
            let key = (
                slug.clone().unwrap_or_else(|| {
                    format!("{:?}:{}", relation.project.provider, relation.project.id)
                }),
                relation.version.clone(),
            );
            if !seen_relations.insert(key) {
                continue;
            }
            let (title, icon_url, url) = relation_display(session, relation);
            if session.relation_has_no_compatible(relation) {
                missing.push(AddRowInit {
                    title,
                    provider: relation.project.provider.display_name().to_string(),
                    subtitle: "无兼容版本".to_string(),
                    icon_url,
                    icon_name,
                    url,
                    tooltip: "",
                    action: None,
                    source: source.clone(),
                    icons: Arc::clone(icons),
                });
                continue;
            }
            if let Some(slug) = slug.as_deref()
                && let Some(current) = session.current().projects.get(slug)
            {
                let Some(target) = session.resolved_relation_target(relation) else {
                    continue;
                };
                if session.current().action(slug, target).is_none() {
                    continue;
                }
                let current_label = installed_labels(current);
                let target_label = version_label(target);
                installed.push(AddRowInit {
                    title,
                    provider: relation.project.provider.display_name().to_string(),
                    subtitle: format!("已安装 {current_label} → {target_label} · 点击添加升级"),
                    icon_url,
                    icon_name,
                    url,
                    tooltip: "添加该依赖的升级",
                    action: Some(AddRowAction::Dependency(Box::new(relation.clone()))),
                    source: source.clone(),
                    icons: Arc::clone(icons),
                });
            } else {
                let resolved = session.resolved_relation_target(relation);
                let subtitle = match relation.version.as_deref() {
                    Some(version) => {
                        let label = resolved
                            .map(version_label)
                            .unwrap_or_else(|| version.to_string());
                        format!("指定版本 {label} · 点击添加")
                    }
                    None => match resolved {
                        Some(target) => format!("未安装 → {}", version_label(target)),
                        None => "未安装 · 点击添加".to_string(),
                    },
                };
                missing.push(AddRowInit {
                    title,
                    provider: relation.project.provider.display_name().to_string(),
                    subtitle,
                    icon_url,
                    icon_name,
                    url,
                    tooltip: "恢复或添加必需依赖",
                    action: Some(AddRowAction::Dependency(Box::new(relation.clone()))),
                    source: source.clone(),
                    icons: Arc::clone(icons),
                });
            }
        }
    }

    let mut optional = Vec::new();
    let mut optional_has_unavailable = false;
    for candidate in &session.graph().pending {
        let summary = session.summary_for_version(&candidate.version);
        let title = summary
            .map(|summary| summary.name.clone())
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| candidate.slug.clone());
        let icon_url = summary.and_then(|summary| summary.icon_url.clone());
        let url = summary.and_then(|summary| {
            session
                .context()
                .providers
                .version_page_url(summary, &candidate.version.summary)
                .or_else(|| (!summary.page_url.is_empty()).then(|| summary.page_url.clone()))
        });
        let new_label = version_label(&candidate.version);
        let (subtitle, tooltip) =
            if let Some(current) = session.current().projects.get(&candidate.slug) {
                (
                    format!("已安装 {} → {new_label}", installed_labels(current)),
                    "一并升级可选依赖",
                )
            } else {
                (format!("未安装 → {new_label}"), "一并安装可选依赖")
            };
        optional.push(AddRowInit {
            title,
            provider: candidate
                .version
                .summary
                .project
                .provider
                .display_name()
                .to_string(),
            subtitle,
            icon_url,
            icon_name,
            url,
            tooltip,
            action: Some(AddRowAction::Candidate {
                project: candidate.version.summary.project.clone(),
                version_id: candidate.version.summary.id.clone(),
            }),
            source: source.clone(),
            icons: Arc::clone(icons),
        });
    }

    let mut seen_unavailable = HashSet::new();
    for node in &session.graph().nodes {
        if !session.node_compatible(&node.version) {
            continue;
        }
        for relation in node
            .version
            .relations
            .iter()
            .filter(|relation| relation.kind == RelationKind::Optional)
        {
            if !session.relation_has_no_compatible(relation) {
                continue;
            }
            let summary = session.summary_for_project(&relation.project);
            let slug = summary.map(|summary| summary.slug.clone());
            if slug
                .as_deref()
                .is_some_and(|slug| session.graph().find_node(slug).is_some())
            {
                continue;
            }
            let key = (
                slug.unwrap_or_else(|| {
                    format!("{:?}:{}", relation.project.provider, relation.project.id)
                }),
                relation.version.clone(),
            );
            if !seen_unavailable.insert(key) {
                continue;
            }
            let (title, icon_url, url) = relation_display(session, relation);
            optional_has_unavailable = true;
            optional.push(AddRowInit {
                title,
                provider: relation.project.provider.display_name().to_string(),
                subtitle: "无兼容版本".to_string(),
                icon_url,
                icon_name,
                url,
                tooltip: "",
                action: None,
                source: source.clone(),
                icons: Arc::clone(icons),
            });
        }
    }

    RowsSnapshot {
        warnings_text,
        has_changes,
        changed,
        installed,
        missing,
        optional,
        optional_has_unavailable,
    }
}

pub(super) fn version_label(version: &ProjectVersion) -> String {
    let fallback = version
        .primary_file()
        .map(|file| file.filename.as_str())
        .unwrap_or("");
    version.summary.label(fallback)
}

pub(super) fn installed_labels(installed: &Installed) -> String {
    let labels: Vec<String> = installed
        .files
        .iter()
        .map(|file| {
            file.version_label
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| file.version_id.clone())
        })
        .collect();
    labels.join(" / ")
}

pub(super) fn display_name(name: &str, fallback: &str) -> String {
    if name.trim().is_empty() {
        fallback.to_string()
    } else {
        name.to_string()
    }
}

pub(super) fn node_display_name(
    session: &ChangeSession,
    slug: &str,
    version: &ProjectVersion,
) -> String {
    let name = session
        .summary_for_version(version)
        .map(|summary| summary.name.as_str())
        .unwrap_or("");
    display_name(name, slug)
}

fn relation_display(
    session: &ChangeSession,
    relation: &Relation,
) -> (String, Option<String>, Option<String>) {
    let summary = session.summary_for_project(&relation.project);
    let title = summary
        .map(|summary| summary.name.clone())
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| relation.project.id.clone());
    let icon_url = summary.and_then(|summary| summary.icon_url.clone());
    let url = summary
        .and_then(|summary| (!summary.page_url.is_empty()).then(|| summary.page_url.clone()));
    (title, icon_url, url)
}

fn node_row_init(
    session: &ChangeSession,
    node: &dmcl_content::Node,
    action: ChangeAction,
    is_root: bool,
    source: &Source,
    icons: &IconCache,
    icon_name: &'static str,
) -> NodeRowInit {
    let summary = session.summary_for_version(&node.version).or_else(|| {
        session
            .current()
            .projects
            .get(&node.slug)
            .and_then(|installed| installed.summary.as_ref())
    });
    let title = display_name(
        summary.map(|summary| summary.name.as_str()).unwrap_or(""),
        &node.slug,
    );
    let provider = node
        .version
        .summary
        .project
        .provider
        .display_name()
        .to_string();
    let icon_url = summary.and_then(|summary| summary.icon_url.clone());
    let url = summary.and_then(|summary| {
        session
            .context()
            .providers
            .version_page_url(summary, &node.version.summary)
            .or_else(|| (!summary.page_url.is_empty()).then(|| summary.page_url.clone()))
    });
    let new_label = version_label(&node.version);
    let old_label = session
        .current()
        .projects
        .get(&node.slug)
        .map(installed_labels)
        .filter(|label| !label.is_empty());
    let subtitle = match action {
        ChangeAction::New => format!("未安装 → {new_label}"),
        _ => match old_label {
            Some(old) => format!("{old} → {new_label}"),
            None => new_label,
        },
    };
    let badge = match action {
        ChangeAction::New => "新增",
        ChangeAction::Upgrade => "升级",
        ChangeAction::Downgrade => "降级",
        ChangeAction::Replace => "替换",
    };
    NodeRowInit {
        slug: node.slug.clone(),
        title,
        provider,
        subtitle,
        badge,
        is_dependency: !is_root,
        cancel_label: cancel_label(Some(action)),
        icon_url,
        icon_name,
        url,
        source: source.clone(),
        icons: Arc::clone(icons),
    }
}

pub(super) fn cancel_label(action: Option<ChangeAction>) -> &'static str {
    match action {
        Some(ChangeAction::New) => "取消添加",
        Some(ChangeAction::Upgrade) => "取消升级",
        Some(ChangeAction::Downgrade) => "取消降级",
        Some(ChangeAction::Replace) => "取消替换",
        None => "取消更改",
    }
}
