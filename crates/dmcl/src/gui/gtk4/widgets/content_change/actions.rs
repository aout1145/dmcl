//! 内容更改确认的交互动作：改版本、取消更改与命令转换。

use dmcl_content::{ChangeAction, ChangeSession, ProjectRef, Relation, RelationKind};
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::content_kind_label;

use super::chooser::{ChooserInit, ChooserOut, VersionChooser};
use super::derive::{
    cancel_label, display_name, installed_labels, node_display_name, version_label,
};
use super::removal::{RemovalOut, RemovalRow, RemovalSection, RemoveDialog, RemoveDialogInit};
use super::{ChangeDialog, ChangeDialogMsg};

#[derive(Clone)]
pub(super) enum EditAction {
    AddDependency(Relation),
    AddCandidate {
        project: ProjectRef,
        version_id: String,
    },
    Remove {
        slug: String,
    },
    ReplaceVersion {
        slug: String,
        project: ProjectRef,
        version_id: String,
    },
}

pub(super) async fn run_edit(
    session: &mut ChangeSession,
    action: EditAction,
) -> anyhow::Result<()> {
    match action {
        EditAction::AddDependency(relation) => session.add_dependency(&relation).await,
        EditAction::AddCandidate {
            project,
            version_id,
        } => session.add_candidate(&project, &version_id).await,
        EditAction::Remove { slug } => session.remove_node(&slug).await,
        EditAction::ReplaceVersion {
            slug,
            project,
            version_id,
        } => {
            session
                .replace_node_version(&slug, &project, &version_id)
                .await
        }
    }
}

fn node_subtitle(session: &ChangeSession, slug: &str, node: &dmcl_content::Node) -> String {
    let new_label = version_label(&node.version);
    let Some(current) = session.current().projects.get(slug) else {
        return format!("未安装 → {new_label}");
    };
    let old_label = installed_labels(current);
    let transition = if old_label == new_label {
        old_label.clone()
    } else {
        format!("{old_label} → {new_label}")
    };
    match session.action(node) {
        Some(ChangeAction::New) => format!("未安装 → {new_label}"),
        Some(ChangeAction::Upgrade) => format!("将升级 {transition}"),
        Some(ChangeAction::Downgrade) => format!("将降级 {transition}"),
        Some(ChangeAction::Replace) => format!("将替换 {transition}"),
        None => format!("当前 {old_label}"),
    }
}

fn collect_dependents(session: &ChangeSession, slug: &str) -> (Vec<RemovalRow>, Vec<RemovalRow>) {
    let mut required = Vec::new();
    let mut optional = Vec::new();
    for parent in &session.graph().nodes {
        if parent.slug == slug || !session.node_compatible(&parent.version) {
            continue;
        }
        let mut has_required = false;
        let mut has_optional = false;
        for relation in &parent.version.relations {
            if !matches!(
                relation.kind,
                RelationKind::Required | RelationKind::Optional
            ) {
                continue;
            }
            let target_slug = session
                .summary_for_project(&relation.project)
                .map(|summary| summary.slug.as_str());
            if target_slug != Some(slug) {
                continue;
            }
            match relation.kind {
                RelationKind::Required => has_required = true,
                RelationKind::Optional => has_optional = true,
                _ => {}
            }
        }
        if !has_required && !has_optional {
            continue;
        }
        let summary = session.summary_for_version(&parent.version).or_else(|| {
            session
                .current()
                .projects
                .get(&parent.slug)
                .and_then(|installed| installed.summary.as_ref())
        });
        let name = display_name(
            summary.map(|summary| summary.name.as_str()).unwrap_or(""),
            &parent.slug,
        );
        let row = RemovalRow {
            name,
            provider: parent.version.summary.project.provider.display_name(),
            subtitle: node_subtitle(session, &parent.slug, parent),
            icon_url: summary.and_then(|summary| summary.icon_url.clone()),
        };
        if has_required {
            required.push(row);
        } else {
            optional.push(row);
        }
    }
    (required, optional)
}

fn collect_cascade(session: &ChangeSession, slug: &str) -> Vec<RemovalRow> {
    session
        .nodes_removed_with(slug)
        .into_iter()
        .map(|node| {
            let summary = session.summary_for_version(&node.version).or_else(|| {
                session
                    .current()
                    .projects
                    .get(&node.slug)
                    .and_then(|installed| installed.summary.as_ref())
            });
            let name = display_name(
                summary.map(|summary| summary.name.as_str()).unwrap_or(""),
                &node.slug,
            );
            RemovalRow {
                name,
                provider: node.version.summary.project.provider.display_name(),
                subtitle: node_subtitle(session, &node.slug, &node),
                icon_url: summary.and_then(|summary| summary.icon_url.clone()),
            }
        })
        .collect()
}

fn removal_sections(
    required: Vec<RemovalRow>,
    optional: Vec<RemovalRow>,
    cascade: Vec<RemovalRow>,
    kind_label: &str,
    target_name: &str,
) -> Vec<RemovalSection> {
    let mut sections = Vec::new();
    if !required.is_empty() {
        sections.push(RemovalSection {
            heading: format!("以下{kind_label}依赖于 {target_name}"),
            rows: required,
        });
    }
    if !optional.is_empty() {
        sections.push(RemovalSection {
            heading: format!("以下{kind_label}可选依赖于 {target_name}"),
            rows: optional,
        });
    }
    if !cascade.is_empty() {
        sections.push(RemovalSection {
            heading: "以下内容将一并取消更改".to_string(),
            rows: cascade,
        });
    }
    sections
}

fn cancel_body(
    action: Option<ChangeAction>,
    has_required_dependents: bool,
    is_installed: bool,
) -> String {
    if has_required_dependents && !is_installed {
        return "取消后可能导致依赖缺失。".to_string();
    }
    match action {
        Some(ChangeAction::New) => "取消后不会安装该内容。",
        Some(ChangeAction::Upgrade) => "取消后不会升级该内容。",
        Some(ChangeAction::Downgrade) => "取消后不会降级该内容。",
        Some(ChangeAction::Replace) => "取消后不会替换该内容。",
        None => "取消后不会安装或更改该内容。",
    }
    .to_string()
}

impl ChangeDialog {
    pub(super) fn open_chooser(&mut self, slug: &str, sender: &ComponentSender<Self>) {
        if !self.can_edit() || self.chooser.is_some() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let Some(node) = session
            .graph()
            .find_node(slug)
            .map(|id| session.graph().node(id))
        else {
            return;
        };
        let Some(summary) = session
            .summary_for_version(&node.version)
            .or_else(|| {
                session
                    .current()
                    .projects
                    .get(slug)
                    .and_then(|installed| installed.summary.as_ref())
            })
            .cloned()
        else {
            return;
        };
        let title = format!("选择 {} 的版本", display_name(&summary.name, slug));
        let installed_files = session
            .current()
            .projects
            .get(slug)
            .map(|installed| installed.files.clone())
            .unwrap_or_default();
        let controller = VersionChooser::builder()
            .launch(ChooserInit {
                window: self.window.clone(),
                slug: slug.to_string(),
                title,
                kind: self.context.kind,
                current_summary: summary,
                installed_files,
                providers: self.context.providers.clone(),
                game_version: self.context.game_version.clone(),
                loader: self.context.loader.clone(),
            })
            .forward(sender.input_sender(), ChangeDialogMsg::ChooserOut);
        self.editing_slug = Some(slug.to_string());
        self.chooser = Some(controller);
    }

    pub(super) fn request_remove(&mut self, slug: &str, sender: &ComponentSender<Self>) {
        if !self.can_edit() {
            return;
        }
        let Some(session) = self.session.as_ref() else {
            return;
        };
        let Some(node_id) = session.graph().find_node(slug) else {
            return;
        };
        let node = session.graph().node(node_id);
        let action = session.action(node);
        let label = cancel_label(action);
        let name = node_display_name(session, slug, &node.version);
        let (required, optional) = collect_dependents(session, slug);
        let has_required = !required.is_empty();
        let cascade = collect_cascade(session, slug);
        let is_installed = session.current().projects.contains_key(slug);
        let body = cancel_body(action, has_required, is_installed);
        let sections = removal_sections(
            required,
            optional,
            cascade,
            content_kind_label(self.context.kind),
            &name,
        );
        let controller = RemoveDialog::builder()
            .launch(RemoveDialogInit {
                window: self.window.clone(),
                title: format!("{label} {name}？"),
                body,
                confirm_label: label.to_string(),
                kind: self.context.kind,
                source: self.source.clone(),
                icons: std::sync::Arc::clone(&self.icons),
                sections,
            })
            .forward(sender.input_sender(), ChangeDialogMsg::RemovalOut);
        self.removing_slug = Some(slug.to_string());
        self.removal = Some(controller);
    }

    pub(super) fn handle_removal_out(&mut self, out: RemovalOut, sender: &ComponentSender<Self>) {
        match out {
            RemovalOut::Confirmed => {
                if let Some(slug) = self.removing_slug.take() {
                    self.start_edit(EditAction::Remove { slug }, sender);
                }
            }
            RemovalOut::Closed => {
                self.removal = None;
                self.removing_slug = None;
            }
        }
    }

    pub(super) fn handle_chooser_out(&mut self, out: ChooserOut, sender: &ComponentSender<Self>) {
        match out {
            ChooserOut::Chosen { project, version } => {
                if let Some(slug) = self.editing_slug.take() {
                    self.start_edit(
                        EditAction::ReplaceVersion {
                            slug,
                            project,
                            version_id: version.id,
                        },
                        sender,
                    );
                }
            }
            ChooserOut::Closed => {
                self.chooser = None;
                self.editing_slug = None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_body_uses_the_current_action_unless_a_required_dependency_is_missing() {
        assert_eq!(
            cancel_body(Some(ChangeAction::New), false, false),
            "取消后不会安装该内容。"
        );
        assert_eq!(
            cancel_body(Some(ChangeAction::Upgrade), true, true),
            "取消后不会升级该内容。"
        );
        assert_eq!(
            cancel_body(Some(ChangeAction::New), true, false),
            "取消后可能导致依赖缺失。"
        );
        assert_eq!(
            cancel_body(None, false, true),
            "取消后不会安装或更改该内容。"
        );
        assert_eq!(cancel_label(Some(ChangeAction::Replace)), "取消替换");
    }
}
