//! 需求依赖图：节点由 Arena 独占，边用 `NodeId` 表示。

use crate::model::ProjectVersion;

/// Arena 节点下标。独立 newtype，避免与其它整数索引混用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub(super) usize);

impl NodeId {
    pub fn index(self) -> usize {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    pub slug: String,
    pub version: ProjectVersion,
    /// 依赖边（必需依赖与已选的可选依赖）。
    pub dependencies: Vec<NodeId>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub slug: String,
    pub version: ProjectVersion,
}

/// 需求依赖图：节点由 Arena 独占，边用 `NodeId` 表示。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DesiredGraph {
    pub nodes: Vec<Node>,
    pub roots: Vec<NodeId>,
    /// 全局可选依赖待选列表；每次图变化后重算。
    pub pending: Vec<Candidate>,
}

impl DesiredGraph {
    pub fn find_node(&self, slug: &str) -> Option<NodeId> {
        self.nodes
            .iter()
            .position(|node| node.slug == slug)
            .map(NodeId)
    }

    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id.0]
    }

    pub(super) fn node_mut(&mut self, id: NodeId) -> &mut Node {
        &mut self.nodes[id.0]
    }

    pub(super) fn push_node(&mut self, node: Node) -> NodeId {
        let id = NodeId(self.nodes.len());
        self.nodes.push(node);
        id
    }

    pub fn is_root(&self, id: NodeId) -> bool {
        self.roots.contains(&id)
    }

    pub(super) fn add_edge_if_absent(&mut self, from: NodeId, to: NodeId) {
        let dependencies = &mut self.node_mut(from).dependencies;
        if !dependencies.contains(&to) {
            dependencies.push(to);
        }
    }

    pub(super) fn can_reach(&self, from: NodeId, to: NodeId) -> bool {
        let mut visited = vec![false; self.nodes.len()];
        let mut stack = vec![from];
        while let Some(current) = stack.pop() {
            if current == to {
                return true;
            }
            if visited[current.0] {
                continue;
            }
            visited[current.0] = true;
            stack.extend(self.node(current).dependencies.iter().copied());
        }
        false
    }

    /// 从 `roots` 可达到的节点；`excluded` 中的节点与其相连的边都跳过。
    fn reachable(&self, excluded: &[NodeId]) -> Vec<bool> {
        let mut reached = vec![false; self.nodes.len()];
        let mut stack: Vec<NodeId> = self
            .roots
            .iter()
            .copied()
            .filter(|id| !excluded.contains(id))
            .collect();
        while let Some(current) = stack.pop() {
            if excluded.contains(&current) || reached[current.0] {
                continue;
            }
            reached[current.0] = true;
            stack.extend(self.node(current).dependencies.iter().copied());
        }
        reached
    }

    /// 按从 `roots` 的可达性裁剪并稠密压缩节点，重映射所有 `NodeId`。
    pub(super) fn trim(&mut self, excluded: &[NodeId]) {
        if self.nodes.is_empty() {
            self.roots.clear();
            return;
        }
        let reached = self.reachable(excluded);
        let mut mapping: Vec<Option<NodeId>> = vec![None; self.nodes.len()];
        let mut new_nodes = Vec::new();
        for (old_index, keep) in reached.iter().copied().enumerate() {
            let old_id = NodeId(old_index);
            if !keep || excluded.contains(&old_id) {
                continue;
            }
            mapping[old_index] = Some(NodeId(new_nodes.len()));
            new_nodes.push(Node {
                slug: self.nodes[old_index].slug.clone(),
                version: self.nodes[old_index].version.clone(),
                dependencies: Vec::new(),
            });
        }
        for (old_index, new_id) in mapping.iter().enumerate() {
            let Some(new_id) = *new_id else {
                continue;
            };
            let dependencies = self.nodes[old_index]
                .dependencies
                .iter()
                .filter_map(|dependency| mapping[dependency.0])
                .collect();
            new_nodes[new_id.0].dependencies = dependencies;
        }
        self.roots = self.roots.iter().filter_map(|id| mapping[id.0]).collect();
        self.nodes = new_nodes;
    }
}
