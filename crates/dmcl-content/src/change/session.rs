//! 依赖解析与图编辑会话：打开会话、展开依赖、编辑节点与重算待选列表。

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use anyhow::{Context, Result, anyhow, bail};

use super::graph::{Candidate, DesiredGraph, Node, NodeId};
use super::state::{ChangeAction, ChangeContext, ChangeRoot, CurrentState};
use crate::model::{ProjectRef, ProjectSummary, ProjectVersion, Relation, RelationKind};

/// 依赖解析与图编辑会话；可在后台命令间整体克隆回传。
#[derive(Clone)]
pub struct ChangeSession {
    context: ChangeContext,
    current: CurrentState,
    graph: DesiredGraph,
    summaries: HashMap<ProjectRef, ProjectSummary>,
    resolved: HashMap<(ProjectRef, Option<String>), (ProjectSummary, ProjectVersion)>,
    no_compatible: HashSet<(ProjectRef, Option<String>)>,
    full_versions: HashMap<(ProjectRef, String), ProjectVersion>,
    old_loaded: HashSet<(ProjectRef, String)>,
}

impl std::fmt::Debug for ChangeSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChangeSession")
            .field("context", &self.context)
            .field("current", &self.current)
            .field("graph", &self.graph)
            .finish_non_exhaustive()
    }
}

type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

impl ChangeSession {
    /// 扫描当前状态，加入初始根并展开必需依赖与待选列表。
    pub async fn open(context: ChangeContext, roots: Vec<ChangeRoot>) -> Result<Self> {
        let current = CurrentState::scan(&context).await?;
        let mut session = Self {
            context,
            current,
            graph: DesiredGraph::default(),
            summaries: HashMap::new(),
            resolved: HashMap::new(),
            no_compatible: HashSet::new(),
            full_versions: HashMap::new(),
            old_loaded: HashSet::new(),
        };
        // 先占好全部根节点，再展开依赖：根项目自身的更新不会因为先被别处当作
        // 已安装依赖而落入“默认不勾选”的规则。
        let mut prepared = Vec::with_capacity(roots.len());
        for root in roots {
            session
                .summaries
                .insert(root.summary.project.clone(), root.summary.clone());
            let key = (root.summary.project.clone(), root.version.id.clone());
            let version = match session.full_versions.get(&key) {
                Some(version) => version.clone(),
                None => {
                    let version = session
                        .context
                        .providers
                        .version(&root.summary.project, &root.version.id)
                        .await
                        .with_context(|| format!("获取版本信息失败：{}", root.version.id))?;
                    session.full_versions.insert(key, version.clone());
                    version
                }
            };
            let slug = root.summary.slug;
            if slug.trim().is_empty() {
                bail!("项目 {} 缺少有效的 slug", root.summary.project.id);
            }
            if session.version_compatible(&version) {
                session.ensure_relation_summaries(&version).await?;
            }
            prepared.push((slug, version));
        }
        for (slug, version) in prepared {
            let node = session.insert_root_node(slug, version);
            if !session.graph.roots.contains(&node) {
                session.graph.roots.push(node);
            }
        }
        let roots: Vec<NodeId> = session.graph.roots.clone();
        for root in roots {
            let compatible = {
                let version = &session.graph.node(root).version;
                session.version_compatible(version)
            };
            if compatible {
                session.expand_required(root).await?;
            }
        }
        session.finalize().await?;
        Ok(session)
    }

    pub fn current(&self) -> &CurrentState {
        &self.current
    }

    pub fn graph(&self) -> &DesiredGraph {
        &self.graph
    }

    pub fn context(&self) -> &ChangeContext {
        &self.context
    }

    pub fn action(&self, node: &Node) -> Option<ChangeAction> {
        self.current.action(&node.slug, &node.version)
    }

    pub fn summary_for_project(&self, project: &ProjectRef) -> Option<&ProjectSummary> {
        self.summaries.get(project)
    }

    pub fn summary_for_version(&self, version: &ProjectVersion) -> Option<&ProjectSummary> {
        self.summaries.get(&version.summary.project)
    }

    pub fn node_compatible(&self, version: &ProjectVersion) -> bool {
        self.version_compatible(version)
    }

    /// 已解析过的依赖关系目标版本；用于界面判断已装依赖是否真的有变化。
    pub fn resolved_relation_target(&self, relation: &Relation) -> Option<&ProjectVersion> {
        self.resolved
            .get(&(relation.project.clone(), relation.version.clone()))
            .map(|(_, version)| version)
    }

    /// 依赖关系是否解析过但没有当前游戏版本 / 加载器兼容的版本。
    pub fn relation_has_no_compatible(&self, relation: &Relation) -> bool {
        self.no_compatible
            .contains(&(relation.project.clone(), relation.version.clone()))
    }

    /// 添加一个来自待选列表的候选依赖。
    pub async fn add_candidate(&mut self, project: &ProjectRef, version_id: &str) -> Result<()> {
        let candidate = self
            .graph
            .pending
            .iter()
            .find(|candidate| {
                &candidate.version.summary.project == project
                    && candidate.version.summary.id == version_id
            })
            .cloned()
            .ok_or_else(|| anyhow!("待选依赖已不存在"))?;
        let summary = self
            .summaries
            .get(project)
            .cloned()
            .or_else(|| {
                self.current
                    .projects
                    .get(&candidate.slug)
                    .and_then(|installed| installed.summary.clone())
            })
            .ok_or_else(|| anyhow!("缺少依赖项目摘要"))?;
        self.summaries.insert(project.clone(), summary);
        self.add_node(candidate.slug, candidate.version).await?;
        self.finalize().await
    }

    /// 解析一个必需或可选关系并添加其目标节点（用于勾选已安装依赖升级或恢复缺失依赖）。
    pub async fn add_dependency(&mut self, relation: &Relation) -> Result<()> {
        let Some((summary, version)) = self.resolve_relation(relation).await? else {
            return Ok(());
        };
        if self.graph.find_node(&summary.slug).is_some() {
            return Ok(());
        }
        self.add_node(summary.slug.clone(), version).await?;
        self.finalize().await
    }

    /// 显式改选节点版本（强制替换，可切换平台）。
    pub async fn replace_node_version(
        &mut self,
        slug: &str,
        project: &ProjectRef,
        version_id: &str,
    ) -> Result<()> {
        let node = self
            .graph
            .find_node(slug)
            .ok_or_else(|| anyhow!("节点已不存在：{slug}"))?;
        let key = (project.clone(), version_id.to_string());
        let version = match self.full_versions.get(&key) {
            Some(version) => version.clone(),
            None => {
                let version = self
                    .context
                    .providers
                    .version(project, version_id)
                    .await
                    .with_context(|| format!("获取版本信息失败：{version_id}"))?;
                self.full_versions.insert(key, version.clone());
                version
            }
        };
        self.ensure_summary(project).await?;
        self.replace_node(node, version).await?;
        self.finalize().await
    }

    /// 预览移除节点后会因为不可达而一并裁掉的其它节点。
    pub fn nodes_removed_with(&self, slug: &str) -> Vec<Node> {
        let Some(target) = self.graph.find_node(slug) else {
            return Vec::new();
        };
        let mut remaining = self.graph.clone();
        remaining.roots.retain(|root| *root != target);
        remaining.trim(&[target]);
        let kept: HashSet<&str> = remaining
            .nodes
            .iter()
            .map(|node| node.slug.as_str())
            .collect();
        self.graph
            .nodes
            .iter()
            .filter(|node| node.slug != slug && !kept.contains(node.slug.as_str()))
            .cloned()
            .collect()
    }

    /// 显式移除节点并裁掉不再可达的节点；不修改磁盘。
    pub async fn remove_node(&mut self, slug: &str) -> Result<()> {
        let Some(node) = self.graph.find_node(slug) else {
            return Ok(());
        };
        self.graph.roots.retain(|root| *root != node);
        self.graph.trim(&[node]);
        self.finalize().await
    }

    fn version_compatible(&self, version: &ProjectVersion) -> bool {
        version.summary.is_compatible(
            self.context.game_version.as_deref(),
            self.context.loader.as_deref(),
        )
    }

    async fn ensure_summary(&mut self, project: &ProjectRef) -> Result<ProjectSummary> {
        if let Some(summary) = self.summaries.get(project) {
            return Ok(summary.clone());
        }
        let fetched = self
            .context
            .providers
            .projects(std::slice::from_ref(project))
            .await;
        let Some(summary) = fetched.get(project).cloned() else {
            bail!(
                "无法获取依赖项目信息：{} ({:?})",
                project.id,
                project.provider
            );
        };
        if summary.slug.trim().is_empty() {
            bail!("项目 {} 缺少有效的 slug", project.id);
        }
        self.summaries.insert(project.clone(), summary.clone());
        Ok(summary)
    }

    async fn ensure_relation_summaries(&mut self, version: &ProjectVersion) -> Result<()> {
        let mut refs = Vec::new();
        for relation in &version.relations {
            if matches!(
                relation.kind,
                RelationKind::Required | RelationKind::Optional
            ) && !refs.contains(&relation.project)
            {
                refs.push(relation.project.clone());
            }
        }
        if refs.is_empty() {
            return Ok(());
        }
        let missing: Vec<ProjectRef> = refs
            .into_iter()
            .filter(|project| !self.summaries.contains_key(project))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let fetched = self.context.providers.projects(&missing).await;
        for project in missing {
            let Some(summary) = fetched.get(&project).cloned() else {
                bail!(
                    "无法获取依赖项目信息：{} ({:?})",
                    project.id,
                    project.provider
                );
            };
            if summary.slug.trim().is_empty() {
                bail!("项目 {} 缺少有效的 slug", project.id);
            }
            self.summaries.insert(project, summary);
        }
        Ok(())
    }

    async fn resolve_relation(
        &mut self,
        relation: &Relation,
    ) -> Result<Option<(ProjectSummary, ProjectVersion)>> {
        let summary = self.ensure_summary(&relation.project).await?;
        let key = (relation.project.clone(), relation.version.clone());
        if let Some(cached) = self.resolved.get(&key) {
            return Ok(Some(cached.clone()));
        }
        if self.no_compatible.contains(&key) {
            return Ok(None);
        }
        let chosen = match relation.version.as_deref() {
            Some(pinned) => {
                let version = self
                    .context
                    .providers
                    .version(&relation.project, pinned)
                    .await
                    .with_context(|| format!("获取版本信息失败：{pinned}"))?;
                if self.version_compatible(&version) {
                    self.full_versions.insert(
                        (relation.project.clone(), pinned.to_string()),
                        version.clone(),
                    );
                    Some(version)
                } else {
                    None
                }
            }
            None => None,
        };
        let version = match chosen {
            Some(version) => version,
            None => {
                let picked = self
                    .context
                    .providers
                    .latest_version(
                        &relation.project,
                        self.context.game_version.as_deref(),
                        self.context.loader.as_deref(),
                    )
                    .await
                    .with_context(|| format!("获取项目 {} 的版本列表失败", relation.project.id))?;
                let Some(picked) = picked else {
                    self.no_compatible.insert(key);
                    return Ok(None);
                };
                let version = self
                    .context
                    .providers
                    .version(&relation.project, &picked.id)
                    .await
                    .with_context(|| format!("获取版本 {} 的详细信息失败", picked.id))?;
                self.full_versions
                    .insert((relation.project.clone(), picked.id), version.clone());
                version
            }
        };
        let result = (summary, version);
        self.resolved.insert(key, result.clone());
        Ok(Some(result))
    }

    fn insert_root_node(&mut self, slug: String, version: ProjectVersion) -> NodeId {
        if let Some(existing) = self.graph.find_node(&slug) {
            let current = &self.graph.node(existing).version.summary;
            if !current.same_version(&version.summary)
                && version.summary.published > current.published
            {
                let node = self.graph.node_mut(existing);
                node.version = version;
                node.dependencies.clear();
            }
            return existing;
        }
        let node = self.graph.push_node(Node {
            slug: slug.clone(),
            version,
            dependencies: Vec::new(),
        });
        self.connect_existing_to(&slug, node);
        node
    }

    fn add_node<'a>(
        &'a mut self,
        slug: String,
        version: ProjectVersion,
    ) -> BoxFuture<'a, Result<NodeId>> {
        Box::pin(async move {
            if let Some(existing) = self.graph.find_node(&slug) {
                let current = &self.graph.node(existing).version.summary;
                if !current.same_version(&version.summary)
                    && version.summary.published > current.published
                {
                    self.replace_node(existing, version).await?;
                }
                return Ok(existing);
            }
            let compatible = self.version_compatible(&version);
            if compatible {
                self.ensure_relation_summaries(&version).await?;
            }
            let node = self.graph.push_node(Node {
                slug: slug.clone(),
                version,
                dependencies: Vec::new(),
            });
            self.connect_existing_to(&slug, node);
            if compatible {
                self.expand_required(node).await?;
            }
            Ok(node)
        })
    }

    fn connect_existing_to(&mut self, new_slug: &str, new_node: NodeId) {
        let others: Vec<NodeId> = (0..self.graph.nodes.len())
            .map(NodeId)
            .filter(|id| *id != new_node)
            .collect();
        for other in others {
            if !self.version_compatible(&self.graph.node(other).version) {
                continue;
            }
            let relations = self.graph.node(other).version.relations.clone();
            let declares = relations.iter().any(|relation| {
                matches!(
                    relation.kind,
                    RelationKind::Required | RelationKind::Optional
                ) && self
                    .summaries
                    .get(&relation.project)
                    .is_some_and(|summary| summary.slug == new_slug)
            });
            if declares {
                self.graph.add_edge_if_absent(other, new_node);
            }
        }
    }

    fn expand_required<'a>(&'a mut self, node: NodeId) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let relations = self.graph.node(node).version.relations.clone();
            for relation in relations
                .into_iter()
                .filter(|relation| relation.kind == RelationKind::Required)
            {
                let Some(summary) = self.summaries.get(&relation.project).cloned() else {
                    bail!(
                        "无法获取依赖项目信息：{} ({:?})",
                        relation.project.id,
                        relation.project.provider
                    );
                };
                if let Some(existing) = self.graph.find_node(&summary.slug) {
                    self.add_edge_checked(node, existing);
                    continue;
                }
                let installed = self.current.projects.contains_key(&summary.slug);
                if installed {
                    let Some((_, version)) = self.resolve_relation(&relation).await? else {
                        continue;
                    };
                    if self.current.action(&summary.slug, &version).is_none() {
                        continue;
                    }
                    // 已装且未钉住的必需依赖默认不加入图，只在界面显示已安装升级项；
                    // 解析结果已缓存，界面据此判断是否需要显示。
                    if relation.version.is_none() {
                        continue;
                    }
                    let child = self.add_node(summary.slug.clone(), version).await?;
                    self.add_edge_checked(node, child);
                } else {
                    let Some((_, version)) = self.resolve_relation(&relation).await? else {
                        continue;
                    };
                    let child = self.add_node(summary.slug.clone(), version).await?;
                    self.add_edge_checked(node, child);
                }
            }
            Ok(())
        })
    }

    fn add_edge_checked(&mut self, from: NodeId, to: NodeId) {
        if from == to || self.graph.can_reach(to, from) {
            return;
        }
        self.graph.add_edge_if_absent(from, to);
    }

    fn replace_node<'a>(
        &'a mut self,
        node: NodeId,
        version: ProjectVersion,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            let compatible = self.version_compatible(&version);
            if compatible {
                self.ensure_relation_summaries(&version).await?;
            }
            {
                let target = self.graph.node_mut(node);
                target.version = version;
                target.dependencies.clear();
            }
            if compatible {
                self.expand_required(node).await?;
            }
            Ok(())
        })
    }

    async fn finalize(&mut self) -> Result<()> {
        self.graph.trim(&[]);
        self.recompute_pending().await?;
        self.load_old_published().await;
        Ok(())
    }

    async fn recompute_pending(&mut self) -> Result<()> {
        let relations: Vec<Relation> = self
            .graph
            .nodes
            .iter()
            .filter(|node| self.version_compatible(&node.version))
            .flat_map(|node| {
                node.version
                    .relations
                    .iter()
                    .filter(|relation| relation.kind == RelationKind::Optional)
                    .cloned()
            })
            .collect();
        let mut pending: Vec<Candidate> = Vec::new();
        for relation in relations {
            let Some((summary, version)) = self.resolve_relation(&relation).await? else {
                continue;
            };
            if self.graph.find_node(&summary.slug).is_some()
                || self.current.action(&summary.slug, &version).is_none()
            {
                continue;
            }
            if pending.iter().any(|candidate| {
                candidate.slug == summary.slug
                    && candidate.version.summary.same_version(&version.summary)
            }) {
                continue;
            }
            pending.push(Candidate {
                slug: summary.slug.clone(),
                version,
            });
        }
        self.graph.pending = pending;
        Ok(())
    }

    async fn load_old_published(&mut self) {
        let node_versions: Vec<(String, ProjectVersion)> = self
            .graph
            .nodes
            .iter()
            .map(|node| (node.slug.clone(), node.version.clone()))
            .collect();
        for (slug, target) in node_versions {
            let Some(installed) = self.current.projects.get(&slug) else {
                continue;
            };
            if installed.files.len() != 1 {
                continue;
            }
            let file = &installed.files[0];
            if file.project.provider == target.summary.project.provider
                && file.project.id == target.summary.project.id
                && file.version_id == target.summary.id
            {
                continue;
            }
            let key = (file.project.clone(), file.version_id.clone());
            if self.old_loaded.contains(&key) {
                continue;
            }
            let project = file.project.clone();
            let version_id = file.version_id.clone();
            let old_version = self
                .context
                .providers
                .version(&project, &version_id)
                .await
                .ok()
                .map(|version| version.summary);
            self.old_loaded.insert(key);
            if let Some(installed) = self.current.projects.get_mut(&slug)
                && let Some(file) = installed
                    .files
                    .iter_mut()
                    .find(|file| file.project == project && file.version_id == version_id)
                && let Some(old) = old_version
            {
                file.published = Some(old.published);
                if file
                    .version_label
                    .as_deref()
                    .is_none_or(|label| label.trim().is_empty())
                {
                    let fallback = old
                        .primary_file()
                        .map(|file| file.filename.as_str())
                        .unwrap_or("");
                    file.version_label = Some(old.label(fallback));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests;
