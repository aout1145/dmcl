//! 内容更改确认的交互动作：改版本、移除与命令转换。

use std::sync::Arc;

use dmcl_content::{ChangeAction, ChangeSession, ContentType, ProjectRef, Relation, RelationKind};
use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::pages::download::content::{content_icon_name, content_kind_label};
use crate::gui::gtk4::widgets::online_icon::IconCache;
use crate::gui::gtk4::widgets::remote_icon::{RemoteIcon, RemoteIconInit};

use super::chooser::{ChooserInit, ChooserOut, VersionChooser};
use super::derive::{display_name, installed_labels, node_display_name, version_label};
use super::rows::title_with_provider;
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

struct RemovalRowInfo {
    name: String,
    provider: &'static str,
    subtitle: String,
    icon_url: Option<String>,
}

fn node_subtitle(session: &ChangeSession, slug: &str, node: &dmcl_content::Node) -> String {
    let new_label = version_label(&node.version);
    if let Some(current) = session.current().projects.get(slug) {
        let old_label = installed_labels(current);
        if session.action(node).is_some() && old_label != new_label {
            format!("{old_label} → {new_label}")
        } else {
            old_label
        }
    } else {
        format!("未安装 → {new_label}")
    }
}

fn collect_dependents(
    session: &ChangeSession,
    slug: &str,
) -> (Vec<RemovalRowInfo>, Vec<RemovalRowInfo>) {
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
        let row = RemovalRowInfo {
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

fn collect_cascade(session: &ChangeSession, slug: &str) -> Vec<RemovalRowInfo> {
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
            RemovalRowInfo {
                name,
                provider: node.version.summary.project.provider.display_name(),
                subtitle: node_subtitle(session, &node.slug, &node),
                icon_url: summary.and_then(|summary| summary.icon_url.clone()),
            }
        })
        .collect()
}

fn build_list(
    rows: Vec<RemovalRowInfo>,
    kind: ContentType,
    source: Source,
    icons: IconCache,
) -> (adw::PreferencesGroup, Vec<Controller<RemoteIcon>>) {
    let group = adw::PreferencesGroup::new();
    let mut controllers = Vec::new();
    for info in rows {
        let icon = RemoteIcon::builder()
            .launch(RemoteIconInit {
                container_size: 40,
                icon_size: 40,
                fallback_icon: content_icon_name(kind),
                fallback_pixel_size: 28,
                source: source.clone(),
                icons: Arc::clone(&icons),
                url: info.icon_url,
            })
            .detach();
        let icon_widget = icon.widget().clone();
        controllers.push(icon);

        let title_markup = title_with_provider(&info.name, info.provider);
        let row = adw::ActionRow::new();
        row.set_use_markup(true);
        row.set_title(&title_markup);
        row.set_title_lines(1);
        row.set_subtitle(&glib::markup_escape_text(&info.subtitle));
        row.set_subtitle_lines(1);
        row.add_prefix(&icon_widget);
        group.add(&row);
    }
    (group, controllers)
}

fn append_section(
    content: &gtk::Box,
    heading: String,
    rows: Vec<RemovalRowInfo>,
    kind: ContentType,
    source: Source,
    icons: IconCache,
    controllers: &mut Vec<Controller<RemoteIcon>>,
) {
    if rows.is_empty() {
        return;
    }
    let label = gtk::Label::new(Some(&heading));
    label.set_xalign(0.0);
    label.add_css_class("heading");
    content.append(&label);
    let (group, mut icon_controllers) = build_list(rows, kind, source, icons);
    controllers.append(&mut icon_controllers);
    content.append(&group);
}

fn build_removal_extra(
    required: Vec<RemovalRowInfo>,
    optional: Vec<RemovalRowInfo>,
    cascade: Vec<RemovalRowInfo>,
    kind: ContentType,
    target_name: &str,
    source: Source,
    icons: IconCache,
) -> (gtk::Box, Vec<Controller<RemoteIcon>>) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let mut controllers = Vec::new();
    let kind_label = content_kind_label(kind);
    append_section(
        &content,
        format!("以下{kind_label}依赖于 {target_name}"),
        required,
        kind,
        source.clone(),
        Arc::clone(&icons),
        &mut controllers,
    );
    append_section(
        &content,
        format!("以下{kind_label}可选依赖于 {target_name}"),
        optional,
        kind,
        source.clone(),
        Arc::clone(&icons),
        &mut controllers,
    );
    append_section(
        &content,
        "以下内容将一并移除".to_string(),
        cascade,
        kind,
        source,
        icons,
        &mut controllers,
    );
    (content, controllers)
}

fn removal_body(
    action: Option<ChangeAction>,
    has_required_dependents: bool,
    is_installed: bool,
) -> String {
    if has_required_dependents && !is_installed {
        return "移除后可能导致依赖缺失。".to_string();
    }
    match action {
        Some(ChangeAction::New) => "移除后将不会安装该内容。",
        Some(ChangeAction::Upgrade) => "移除后将不会升级该内容。",
        Some(ChangeAction::Downgrade) => "移除后将不会降级该内容。",
        Some(ChangeAction::Replace) => "移除后将不会替换该内容。",
        None => "移除后将不会安装或更改该内容。",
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
        let controller = VersionChooser::builder()
            .launch(ChooserInit {
                window: self.window.clone(),
                slug: slug.to_string(),
                title,
                kind: self.context.kind,
                current_summary: summary,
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
        let name = node_display_name(session, slug, &node.version);
        let (required, optional) = collect_dependents(session, slug);
        let has_required = !required.is_empty();
        let cascade = collect_cascade(session, slug);
        let is_installed = session.current().projects.contains_key(slug);
        let body = removal_body(session.action(node), has_required, is_installed);
        let dialog = adw::AlertDialog::new(Some(&format!("移除 {name}？")), Some(&body));
        let mut icon_controllers = Vec::new();
        if !required.is_empty() || !optional.is_empty() || !cascade.is_empty() {
            let (extra, controllers) = build_removal_extra(
                required,
                optional,
                cascade,
                self.context.kind,
                &name,
                self.source.clone(),
                Arc::clone(&self.icons),
            );
            icon_controllers = controllers;
            let scrolled = gtk::ScrolledWindow::builder()
                .hscrollbar_policy(gtk::PolicyType::Never)
                .propagate_natural_height(true)
                .max_content_height(360)
                .child(&extra)
                .build();
            dialog.set_extra_child(Some(&scrolled));
        }
        dialog.add_response("cancel", "取消");
        dialog.add_response("remove", "移除");
        dialog.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        let slug = slug.to_string();
        dialog.connect_response(None, move |dialog, response| {
            let _keep_icons = &icon_controllers;
            if response == "remove" {
                let _ = input.send(ChangeDialogMsg::RemoveConfirmed(slug.clone()));
            }
            dialog.close();
        });
        dialog.present(Some(&self.window));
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
    fn removal_body_uses_the_current_action_unless_a_required_dependency_is_missing() {
        assert_eq!(
            removal_body(Some(ChangeAction::New), false, false),
            "移除后将不会安装该内容。"
        );
        assert_eq!(
            removal_body(Some(ChangeAction::Upgrade), true, true),
            "移除后将不会升级该内容。"
        );
        assert_eq!(
            removal_body(Some(ChangeAction::New), true, false),
            "移除后可能导致依赖缺失。"
        );
        assert_eq!(
            removal_body(None, false, true),
            "移除后将不会安装或更改该内容。"
        );
    }
}
