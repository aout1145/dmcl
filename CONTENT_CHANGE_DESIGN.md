# 内容更改确认设计

用一个统一的“内容更改确认”对话框取代现有三处界面与逻辑：

- 内容下载页的 `confirm/`（添加前的项目/依赖确认框）
- 内容下载页的 `pending.rs`（待下载列表对话框与改版本）
- 本地内容管理页的 `upgrade/dialog.rs`（升级确认框）

同时删除内容下载页的“需要确认模式”（`ContentDownloadMode`）以及对应首选项。
所有更改（新安装、升级、降级/替换、依赖变更）统一由“当前状态 + 需求依赖图”的差异驱动。

---

## 1. 总体模型

```text
CurrentState（磁盘实际状态，按节点键跨平台聚合）
        +
DesiredGraph（需求依赖图：节点 + 必需依赖边 + 可选依赖待选列表）
        │
        ├─ 对比 CurrentState → 列表行、动作标签（新增/升级/降级/替换）
        │
        └─ 确认 → ApplyPlan（下载目标 + 待清理旧文件）→ 下载任务
```

- 节点只保存非空 `slug` 与 `ProjectVersion`；项目名称、图标、页面链接等 `ProjectSummary` 信息不进图，由外部摘要缓存按 slug / `ProjectRef` 查询。
- 节点按 **slug** 合并跨平台重复项目（slug 由提供方转换时保证非空，见 3.1）；一个节点只选择某一个平台的某一个版本。
- 一次操作可有多个根，但每个节点及依赖边都来自该节点当前选定平台的项目版本；不同平台的同 slug 项目合并到同一个节点。
- 节点存在表示“希望安装到该目标版本”；节点不存在表示“不安装/保持当前”，没有额外排除集合。
- 每次更改只产生一次确认并立即提交，不再跨点击累积待下载项。

---

## 2. CurrentState：当前实际状态

按节点键跨平台聚合；同一个模组从不同平台识别出的文件都归到同一项下。

```rust
pub struct CurrentState {
    /// 按非空 slug 聚合（slug 由提供方构造摘要时校验保证）。
    pub projects: BTreeMap<String, Installed>,
    /// 未识别到任何平台项目的路径；不删除，只参与目标路径冲突检查。
    pub unknown_paths: Vec<PathBuf>,
}

pub struct Installed {
    pub summary: Option<ProjectSummary>, // 图外摘要缓存提供的展示信息
    pub files: Vec<InstalledFile>,       // 同一项目可能重复安装多个文件
}

pub struct InstalledFile {
    /// 识别到该文件的平台项目（跨平台按 slug 合并后，不同文件可能有不同 provider）。
    pub project: ProjectRef,
    pub path: PathBuf,
    pub disabled: bool,
    /// 本地文件内容的 SHA-1；用于跨平台精确判断是否是同一份文件。
    pub sha1: String,
    pub version_id: String,
    pub version_label: Option<String>,
    /// 需要比较升级/降级时懒加载；不能比较时界面回退为“替换”。
    pub published: Option<OffsetDateTime>,
}
```

### 获取方式

1. 列出当前内容目录（如 `.../mods`）中该类型的顶层内容条目；
2. 复用 `dmcl-cache` 的文件摘要缓存计算 SHA1，用已注册的全部平台识别；
3. 按 `summary.slug` 把识别结果聚合到 `CurrentState.projects`（跨平台同 slug 归到同一项）；
4. 用 `Providers::projects` 批量补项目摘要用于展示（本地扫描已有名称/图标可直接复用）；
5. 目录形态、没有单文件哈希的资源包/光影，不进入已识别项目，只记入 `unknown_paths`。

### 规则

- 同一节点键下可以有多个文件（包括同一平台重复、跨平台同 slug 文件），全部保存在 `files`。
- `.disabled` 属于文件状态；替换时目标文件名沿用旧文件的停用状态。
- 未识别文件、与本次更改无关的项目绝不删除或改写，只在目标路径冲突时报错拒绝。
- 对话框打开时扫描一次；确认更改任务成功后再刷新（或由已有目录 watcher/摘要缓存失效触发刷新）。

---

## 3. DesiredGraph：需求依赖图

节点由 Arena 持有，依赖边用 `NodeId` 表示；节点只保存 slug 与完整版本：

```rust
/// Arena 节点下标。独立 newtype，避免与边/其它索引混用。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(usize);

impl NodeId {
    fn index(self) -> usize {
        self.0
    }
}

pub struct Node {
    pub slug: String,            // 非空；节点键
    pub version: ProjectVersion, // 完整版本：VersionSummary + relations + files
    /// 依赖边：必需依赖与用户已选的可选依赖。
    pub dependencies: Vec<NodeId>,
}

pub struct Candidate {
    pub slug: String,
    pub version: ProjectVersion, // 发现时已解析好的具体版本
}

/// Arena 图：节点与版本由图独占，边用 NodeId 表示。
pub struct DesiredGraph {
    pub nodes: Vec<Node>,
    /// 根节点 ID。
    pub roots: Vec<NodeId>,
    /// 全局可选依赖待选列表，纯节点信息，不带边。
    pub pending: Vec<Candidate>,
}
```

- `ProjectVersion` 自带 `VersionSummary`（项目 `ProjectRef`、版本 id、版本号、`display_name`、`published`、下载文件等）和完整 `relations`，足以完成图操作、差异比较、下载与清理；因此 `Node` 不需要再存 `ProjectSummary`。
- `ProjectSummary` 独有的项目名称、图标、页面链接等只用于界面展示，放在图外的摘要缓存（按 `slug` 或 `ProjectRef` 查询，添加节点/解析依赖时本来就会取得 `ProjectSummary`，直接缓存即可）；需要显示时再取，不把展示数据混入图节点。
- 节点是选定版本的唯一所有者，`ProjectVersion` 直接存入 `Node` / `Candidate`，不需要 `Rc`；`CurrentState.Installed.summary` 也直接保存 `ProjectSummary`，后台命令返回的状态可跨线程。`ProjectVersion` 的克隆代价小且只在解析、改选版本等非热点处发生；需要遍历依赖同时修改图时，先取出所需的 `relations` 列表或目标信息再改图，不靠 `Rc` 绕过借用检查。图边仍然只有 `NodeId`，节点由 Arena 独占，配合稠密重建即可修改。

### 3.1 节点键：slug（保证非空）

```rust
/// 节点键就是 ProjectSummary.slug；提供方转换摘要时保证非空。
type NodeKey = String;
```

- Modrinth 的项目/搜索响应与 CurseForge 的 Mod 对象中，`slug` 都是必填字符串，并且是项目 URL 的路径段；线上有效项目不会为空。
- 为了让这个前提成为代码保证，而不是散落在各处的 `slug.is_empty()` 防御：在两个 provider 构造 `ProjectSummary` 时显式校验 `slug.trim()` 非空，为空则视为无效数据（跳过该项目 / 返回错误），不生成 `ProjectSummary`。因此进入 `CurrentState`、图节点和摘要缓存的 `slug` 都保证非空。
- 比较时按字符串精确匹配（与现有 `same_project` 行为一致，不额外做大小写归一化）；非空 slug 相同的跨平台项目合并为一个节点。

### 3.2 Arena 表示与不变量

- `NodeId` 只是 `usize` 的 newtype 包装，是 Rust 图/Arena 代码的常见做法（如 `petgraph::graph::NodeIndex`、各类 arena 的 key 类型）：比裸 `usize` 可读，能防止节点下标与其它整数混用；图内部通过 `graph.node(id)` / `graph.node_mut(id)`（或 `impl Index<NodeId>`）取节点，`NodeId` 只在图模块内部和单次操作中流转，不暴露给 UI 或跨操作保存。
- `nodes` 是节点的唯一存储，节点身份即 `NodeId`；同一 slug 最多一个节点；查找节点时线性扫描 `nodes` 比较 `node.slug` 即可，不需要哈希表。
- 图对外（UI、命令、缓存）只按 `slug` / `ProjectRef` / `(ProjectRef, version id)` 定位节点；`NodeId` 不跨操作保存。
- 始终维持：除单次 `add_node` 递归展开期间的中间态外，`nodes` 中所有节点都能从 `roots` 可达；`roots` 中保存有效 `NodeId` 且不重复。
- 删除节点、可达性裁剪后用稠密重建压缩 `nodes`，同时把所有 `dependencies` 中的 `NodeId` 和 `roots` 一起重映射，不留空洞：
  1. 标记要排除的节点（显式删除的节点）；
  2. 从剩余 `roots` 出发 DFS，跳过被排除节点和指向它的边，收集保留的旧 `NodeId`；
  3. 按旧下标升序把保留节点搬进新 `Vec<Node>`，建立旧 `NodeId` → 新 `NodeId` 映射；
  4. 用映射重写每个节点的 `dependencies`（去掉指向非保留节点的边）、重写 `roots`；
  5. 替换 `DesiredGraph.nodes` 与 `roots`。
- 因为删除会重映射 `NodeId`，不跨图操作保存 `NodeId`；如果将来不想压缩、允许空洞并按代际防 stale ID，也可以改用 `slotmap` / `generational-arena` 这类库，但当前规模不需要引入依赖。
- `can_reach(from: NodeId, to: NodeId)` 用长度等于 `nodes.len()` 的 `visited: Vec<bool>` 做 DFS 即可，不需要创建顺序或额外图结构。

---

## 4. 基本图操作

### 4.1 加入节点

向图中加入 `(slug: String, version: ProjectVersion)`（`slug` 来自解析得到的 `ProjectSummary.slug`，摘要本身留在图外缓存）：

- 先按 `slug` 查找已有节点；
- 若已存在：
  - 先判断两个版本是否表示同一发布版本（跨平台按主文件哈希等精确身份，不依赖发布时间，不解析展示标题里的版本号）：同一版本保持已有节点不变；不同版本才比较 `published`，**较新者替换节点的平台与版本**；较早则保持已有节点不变，只返回已有节点用于连边；
  - 替换节点时保持 `NodeId`、`slug`、入边与根身份不变，只替换 `version` 并清空重建它的出边（见下），随后做可达性裁剪；
  - 显式用户改选版本不走“较新者胜”限制，直接强制替换（见 4.4）。
- 若不存在，新建节点，加入过程固定分三步，**不需要记录创建顺序**：

1. **先建现有节点 → 新节点的入边**

   创建新节点（`dependencies` 为空），追加到 `nodes` 得到新 `NodeId`；扫描 `nodes` 中所有现有节点（包括本次操作已新建、尚未完成展开的节点）：
   - 查该节点 `node.version.relations` 中的必需/可选关系，解析其目标项目的 `ProjectSummary`（图外摘要缓存按 `ProjectRef` 查询）得到目标 slug；
   - 如果目标 slug 与新节点的 `slug` 相同，则建立 `现有节点 -> 新节点` 的边；
   - 新节点此时还没有任何出边，所以这些入边不可能成环；
   - 先建立入边保证后面即使新节点的依赖指回父节点，被丢弃的是回边，根到新节点的路径始终保留，不会因可达性裁剪把新节点删掉。

2. **再展开新节点自己的必需依赖**

   遍历新节点 `version.relations` 中的必需依赖 `D`：
   - 按钉住版本优先、否则最新兼容版解析出目标 `(ProjectSummary, ProjectVersion)`，摘要进图外缓存，取目标 `slug`；
   - 若目标已在图中：建立 `新节点 -> 已有节点` 的边之前，先检查是否存在从已有节点回到新节点的路径；若存在会成环，跳过这条边不建；否则建立边；
   - 若目标不在图中：递归执行“加入节点”。递归加入时第一步会扫描现有节点（包括父节点）的依赖信息，自动建立 `父节点 -> 目标` 的边，然后继续展开目标的依赖。

3. **可选依赖进入待选列表**

   遍历新节点 `version.relations` 中的可选依赖：立即解析具体版本（关系钉住且兼容则用钉住版本，否则取当前实例游戏版本/加载器下的最新兼容版），得到完整 `(ProjectSummary, ProjectVersion)`，把 `Candidate { slug, version }` 放进 `DesiredGraph.pending`。
   - 按 slug + 平台/版本合并去重；
   - 若可选项目已经有节点在图里，则不加入或刷新时自动剔除；
   - 依赖解析发生请求 / 数据错误时整个对话框加载失败（显示错误并允许重试，与旧确认框一致）；若只是没有兼容当前游戏版本或加载器的版本，不报错退出，而是在对应依赖行显示“无兼容版本”且不提供添加操作。

伪代码：

```rust
fn add_node(
    graph: &mut DesiredGraph,
    slug: String,
    version: ProjectVersion,
) -> NodeId {
    if let Some(existing) = find_node(graph, &slug) {
        if version.summary.published > graph.node(existing).version.summary.published {
            replace_node(graph, existing, version, /*force=*/false);
        }
        return existing;
    }

    let node = graph.push_node(Node {
        slug,
        version,
        dependencies: Vec::new(),
    });

    // 1. 现有节点（含本次临时新建节点）中声明依赖新节点的，先连 现有 -> 新
    for other in graph.node_ids() {
        if other == node {
            continue;
        }
        for relation in graph.node(other).version.relations {
            if relation_target_slug(graph, relation) == graph.node(node).slug {
                add_edge_if_absent(graph, other, node);
                break;
            }
        }
    }

    // 2. 遍历新节点自己的必需依赖
    let relations = graph.node(node).version.relations.clone();
    for dep in relations.iter().filter(|r| r.kind == RelationKind::Required) {
        let (dep_summary, dep_version) = resolve_dependency(dep); // 钉住优先，否则最新兼容
        cache_summary(&dep_summary); // 图外摘要缓存
        let (dep_slug, dep_version) = (dep_summary.slug.clone(), dep_version);
        if let Some(existing) = find_node(graph, &dep_slug) {
            if !can_reach(graph, existing, node) {
                add_edge_if_absent(graph, node, existing);
            }
            // 否则会成环，不建这条边
        } else {
            let _child = add_node(graph, dep_slug, dep_version);
            // 递归第一步已建立 node -> child
        }
    }

    // 3. 可选依赖解析后加入全局待选列表
    for optional in relations.iter().filter(|r| r.kind == RelationKind::Optional) {
        if let Some((dep_summary, dep_version)) = resolve_optional(optional) {
            cache_summary(&dep_summary);
            push_pending_unique(
                graph,
                Candidate { slug: dep_summary.slug.clone(), version: dep_version },
            );
        }
    }

    node
}
```

- `add_edge_if_absent(graph, from: NodeId, to: NodeId)` 只在 `graph.node(from).dependencies` 尚未包含 `to` 时追加。
- `resolve_dependency` / `resolve_optional` 通过 `Providers` 获取目标项目摘要和完整版本（HTTP 缓存与项目摘要缓存复用）；摘要只用于取 slug 和展示，留在图外；失败时上报错误并使对话框加载失败。
- `can_reach(graph, from: NodeId, to: NodeId)` 沿 `dependencies` 做带 `visited` 的 DFS。
- `replace_node`：替换节点的 `version`（平台可随之切换），清空旧出边并按第 2 步重建新版本的必需依赖边；保留 `NodeId`、`slug`、入边与根身份；最后从 `roots` 做可达性裁剪并重算 `pending`。

### 4.2 待选列表刷新与选择候选

- `pending` **每次图变化后从现存所有节点的可选关系重新计算并去重**（版本解析结果缓存复用）；删除节点、改版本、裁剪后陈旧的候选自动消失，已进入图的项目从待选列表剔除。
- 选择候选节点：调用 `add_node(graph, candidate.slug, candidate.version)`：
  - 若同 slug 已有节点：按 4.1 的发布时间规则合并/保留，并返回已有节点连边；
  - 否则创建节点，第一步自动与所有声明依赖它的现有节点（包括原来的父节点）连边，第二步展开它自己的必需依赖，第三步把它的可选依赖加入 `pending`（随后重算）；
  - 该候选因项目已存在而自然从 `pending` 剔除。

### 4.3 初始构建与默认选择

打开对话框与每次编辑后的解析都先取得当前实例的实例锁再扫描/解析，避免与安装、更新等写盘任务并发；确认后的任务图第一步同样锁定实例，下载与清理在持锁期间完成。

打开对话框时由触发入口提供初始根：

- 下载页选中版本 → 一个根 `(slug, version)`；
- 内容管理“检查更新/升级” → 每个可升级根项目的最新兼容版本各一个根（不再在检查阶段预生成 `UpgradePlan`）；不同平台同 slug 的根按 4.1 的“较新发布时间”合并为一个节点。

先占好全部根节点（同 slug 合并较新版本），再统一展开根的必需与可选依赖；这样根项目自身的更新不会因为先被别的根当作已安装依赖检查而落入“默认不勾选”。展开必需依赖时，对“当前已安装项目”（按 slug 判断，包含跨平台同 slug 的已装文件）应用默认规则：

- 未安装的必需依赖 → 解析目标版本并自动加入图；
- 已安装的必需依赖：
  - 关系钉住版本（`relation.version.is_some()`），且解析出的目标版本与当前已装版本不同 → **默认加入图**（默认勾选升级）；
  - 否则（未钉住，或目标版本等于当前已装版本）→ 不加入图，保持当前版本；界面只在依赖区显示“已安装当前版本”的未勾选升级项，用户勾选时才解析目标并 `add_node`；
- 可选依赖一律不自动加入图，只把解析出的具体版本放进 `pending`；已安装的可选依赖也默认不勾选；若解析出的版本与当前已装版本完全一致（选中后不会产生变化），不进入待选清单。

已安装但不在图中的项目不参与依赖图，不会下载、不会改动。

### 4.4 改选版本（可切换平台）

对任意节点（根或依赖）改选版本：

- 版本选择器只列出当前实例游戏版本与加载器兼容的版本（不按其它 Minecraft 版本分组）；允许切换平台/版本：按 slug 向其它已注册平台查询对应项目，可切换平台并列出该平台的兼容版本；找不到同 slug 项目时只保留当前平台；
- 选定后**强制**更新该节点的 `version`（不受“较新发布时间”限制，允许降级/换平台）；`slug` 不变，保持 `NodeId`、入边、根身份；
- 清空旧出边并按新版本重新展开必需依赖，可选依赖重算进 `pending`；旧版本独有的依赖随后由可达性裁剪清除；
- 若该节点是根，仍保留在 `roots`；之前被删除的必需依赖若新版本仍需要会重新出现。

### 4.5 删除节点与裁剪

用户点击显式取消按钮并确认后（按钮与确认框按动作显示“取消添加 / 取消升级 / 取消降级 / 取消替换”，不对应磁盘删除）：

1. 若在 `roots` 中移出根；
2. 把该节点标记为排除并做一次可达性重建：从剩余 `roots` 出发跳过被排除节点（及其关联入边/出边），不可达节点一并清除；重建时稠密压缩 `nodes` 并重映射所有依赖 `NodeId` 与 `roots`；
3. 重算 `pending`（删除该节点自己贡献的可选候选，并剔除已满足的候选）；
4. 删除只是从需求图中去掉，不影响磁盘当前文件；父节点指向它的边被删除，之后不会再由父节点把它加回来。

界面层可以（不写入图）从现存父节点的 `version.relations` 元数据重新识别“被移除的必需依赖”，显示为缺失/已移除项并允许点击恢复（恢复即重新 `add_node`）；这样删除后仍有提示但图里不存排除状态。

后续如果有新节点依赖同一节点键（新加根、改选版本、选择可选依赖等），`add_node` 会自动重新建节点并连边；符合直观预期。

仅显式取消按钮需要弹出确认框（普通操作样式，不用危险按钮样式）；勾选/取消可选依赖、勾选/取消已装依赖升级开关直接生效，不弹警告。

### 4.6 同一节点键多个来源与版本

- 一个节点键只有一个节点；后来节点依赖已有节点时只连边，不覆盖已有节点版本，除非新来源版本发布时间更新（按 4.1 的“较新者替换”），或用户显式改版本（强制替换）。
- 依赖关系也按 slug 合并：不同平台节点声明的依赖若与现有节点 slug 相同，直接连向同一节点，不另建第二平台节点。
- 每个节点始终只保存一个选定平台的项目摘要与版本；依赖边、DAG、待选候选都基于该节点当前选定版本的 `relations`。
- 节点展示/查询版本时使用该节点的 `slug` 与 `version`；项目名称、图标、页面链接从图外摘要缓存按 `slug` / `version.summary.project` 查询；跨平台旧文件聚合与清理见第 5 节。

### 4.7 环形依赖

- 加入节点时先建入边、再建出边；建出边前用 `can_reach(dep, node)` 检测是否会成环，会成环就不建这条边。
- 替换节点版本/重建出边时同样先保留入边，再按新关系逐条检查建边。
- 图始终保持 DAG，不需要创建顺序、拓扑序或额外哈希。
- 被跳过的回边不落盘；如果之后环被解开（改版本、删除节点），通过重新加入/改选相关节点即可重建该边。这是该简化模型的约定。

---

## 5. Diff、动作标签与 ApplyPlan

### 5.1 从 Diff 派生界面行

比较 `CurrentState` 与图中的节点（按节点键跨平台聚合后的当前项目与节点选定平台/版本）：

```rust
pub enum ChangeAction {
    New,       // 当前未安装
    Upgrade,   // 目标版本发布时间晚于当前
    Downgrade, // 目标版本发布时间早于当前
    Replace,   // 无法判断新旧、平台不同但发布时间相同/未知、或当前存在多个不同版本文件
}
```

- 当前节点键下没有任何文件 → `New`；
- 当前所有文件都与节点“同平台且同版本 id”且只有一个文件 → 无变化，不出现在“将更改”列表；
- 否则先判断目标版本与旧版本是否表示同一发布版本（跨平台将本地文件 SHA-1 与目标主文件 SHA-1 精确比较，不依赖发布时间，不解析展示标题里的版本号）：同一版本无变化；不同版本再比较目标版本 `published` 与旧版本 `published`（旧版本按文件的 `project` + `version_id` 懒加载并缓存）：目标更晚为 `Upgrade`，更早为 `Downgrade`，相同/未知或当前有多个不同版本/跨平台多文件为 `Replace`；
- 动作只用于展示，生成执行计划时不区分动作类型。

### 5.2 ApplyPlan

仅在用户确认时生成：

```rust
pub struct ApplyPlan {
    /// 待下载的目标节点（按 NodeId 从图取 slug / version）与落盘路径。
    pub downloads: Vec<(NodeId, PathBuf)>,
    /// 下载全部成功后要删除的旧文件。
    pub cleanup: Vec<PathBuf>,
}
```

`ApplyPlan::build(current, graph, install_dir) -> Result<ApplyPlan>`：

1. 只处理有变化（`action != None`）的图节点；
2. 目标路径 = 节点 `version` 主文件名（校验无路径穿越）+ 继承当前节点键下旧文件的 `.disabled` 状态；
3. 当前同节点键（跨平台同 slug 聚合）的旧文件中，路径等于目标路径的原地覆盖，不放入清理；其余旧文件全部进入 `cleanup`；
4. 校验：所有下载目标路径不重复；主文件必须有可用下载地址；目标已存在时必须是同一节点键自己的旧文件（原地覆盖）；目标路径不得与其它节点的清理路径冲突；不得覆盖未识别文件或无关已装项目的文件；冲突直接返回 `Err`；
5. 当前未变化项目、未在需求图中的已装项目、未识别文件不产生任何操作。

执行：

- 复用现有下载任务框架：锁实例 → 下载（`.part` 临时文件校验后原子替换）→ 全部成功后删除 `cleanup`；
- 失败/取消时：不删除任何旧文件，回滚本次新建的目标文件（原地覆盖因 `.part` 未替换而保持旧文件）；
- 清理旧文件失败不把已完成的下载判为失败：保留下载结果并单独提示清理错误；
- 成功后刷新当前状态；页面目录 watcher 与文件摘要缓存照常失效刷新。

---

## 6. 对话框交互与界面生成

标题由调用入口通过初始化参数提供，例如下载页为「下载 <项目名>」、内容管理升级为「升级 <项目名>」或「升级 N 个<内容类型>」，不固定为某个通用标题。界面行全部由 `CurrentState`、`DesiredGraph`（节点的 `slug` / `version`）与图外摘要缓存现场派生，不另存 `ChangeItem` / `DependencyChoice`。

### 6.1 行与分组

- **不兼容警告**：根版本与当前实例游戏版本/加载器不兼容时，显示提示并不解析该节点的依赖（只保留根节点，不展开必需/可选依赖，也不展示由它声明的缺失/可选依赖）。
- **将更改（根项目）**：遍历 `roots`，有 `ChangeAction` 的节点逐行展示：
  - 项目图标、名称、平台小字；非根节点在小字里额外标“依赖”；
  - 副标题：`未安装 → vX`（新增），`v旧 → v新`（升级/降级/替换）；动作徽章“新增 / 升级 / 降级 / 替换”；
  - 行尾显式操作按钮：打开平台页面（外链图标，无页面时不显示）、改选版本、取消（按动作显示“取消添加 / 取消升级 / 取消降级 / 取消替换”）；整行不再可点击。
- **根与依赖合并展示**：图中根节点与非根节点只要 `ChangeAction` 有变化就统一放进“将更改”分组；非根节点标题小字标“依赖”，动作徽章与根一致（新增 / 升级 / 降级 / 替换）；同样支持改版本、取消。
- **已安装但未选择升级的依赖**：由节点的 `version.relations`（必需）与 `CurrentState`（按节点键匹配，跨平台）得到；解析目标版本与当前已装版本一致时不显示，确有不同版本才显示当前版本 → 目标版本与添加按钮；默认勾选规则见 4.3；取消勾选直接删除对应节点（不弹警告）。
- **已移除的必需依赖**：图外从现存父节点 `version.relations` 重新识别图中缺失的必需依赖，显示为缺失/已移除提示，可点击恢复（重新 `add_node`）；图内不保存该状态。指定版本的缺失依赖副标题显示“指定版本 X · 点击添加”，未指定版本显示解析目标版本或“未安装 · 点击添加”；无兼容版本显示“无兼容版本”且不提供添加按钮。
- **可选**：来自 `pending`（每次图变后重算，候选已解析出具体平台版本）；默认不勾选，副标题与其他变更行一致显示“未安装 → 目标版本”或“已安装当前版本 → 目标版本”（无兼容版本显示“无兼容版本”）；勾选调用 `add_node(candidate)`，取消即删除节点（不弹警告）。无兼容版本条目存在时分组说明改为“默认不安装；无兼容版本的条目无法添加”。
- 没有变更时显示 `AdwStatusPage`“没有需要更改的内容”，操作栏只保留关闭；加载失败页同样使用 `AdwStatusPage` 并提供重试 / 关闭。
- 行标题与副标题最多两行；图标统一 32px；底部操作栏放在 `AdwToolbarView` 的 bottom bar。

### 6.2 交互

- **改版本**：任意根或依赖行点击编辑 → 复用版本选择组件（平台可切换）→ 强制替换该节点版本并重新解析/刷新图与行。版本列表中与当前已装文件同身份的版本标“已安装”，点击它只关闭选择器、不提交更改；切换平台后按该平台的已装文件身份匹配。
- **取消**：显式取消按钮前弹出独立的确认对话框（不借用宽度受限的 `AdwAlertDialog`）；标题与确认按钮按当前动作显示“取消添加 / 取消升级 / 取消降级 / 取消替换”（确认按钮用建议样式强调），关闭确认框的按钮为“返回”，避免与“取消添加”等确认文案混淆；正文说明取消后不会安装 / 升级 / 降级 / 替换；若有父节点依赖该项，按关系分组显示“以下<内容类型>依赖于 <名称>”与“以下<内容类型>可选依赖于 <名称>”，列表行显示父项目（图标、名称，副标题带平台与“将升级 / 将降级 / 将替换 / 当前”或未安装目标），分组标题使用 heading 样式，列表放在透明滚动容器内的无阴影独立圆角卡片中，避免 `boxed-list` 露出四角深色阴影。若有会因不可达而一并裁剪的节点，另以“以下内容将一并取消更改”标题列出行。确认框内的行均不显示行尾徽章。只有当前项目尚未安装且存在必需依赖父项目时，才直接显示“取消后可能导致依赖缺失”。确认后执行 4.5；不卸载磁盘内容。勾选开关类操作不弹警告。
- **勾选可选依赖 / 已装依赖升级**：添加节点（可能递归带出必需依赖），刷新待选列表与界面。
- **确认**：生成 `ApplyPlan`；有冲突时在操作栏上方固定显示错误且不提交任务；成功后启动下载任务并**立即关闭对话框**，任务在后台/任务页执行，失败通过任务卡片或 toast 提示；下载成功但清理旧文件失败时单独提示清理错误。
- **取消/关闭**：直接丢弃整个图，不写盘。
- **异步与并发**：初始扫描和任意编辑触发的解析可能异步进行；每次编辑递增代次，只接受最新代次结果。首次打开与重试显示整页加载状态；已有内容时编辑保持列表可见但禁用，底部显示解析状态。失败显示错误页并允许重试。
- **加载失败**：任一必需依赖或可选依赖在发现/解析具体版本时发生请求或数据错误，整个对话框显示加载失败并允许重试；没有兼容版本时显示“无兼容版本”行，不中止对话框。

### 6.3 单一入口与模式移除

- 下载页点击版本：直接进入“读取当前状态 → 构建图（初始根为该版本）→ 显示内容更改确认”；不再有“需要确认模式”/“无须确认模式”分支，不再保留待下载列表悬浮按钮与 `PendingDirty` 关闭确认。
- 内容管理页“检查更新/单项升级/升级全部”：检查任务只返回各根项目的最新兼容版本；拿到结果后用同一对话框构建图，支持可选依赖选择、已装依赖升级、逐项取消。
- 跨平台升级候选（Modrinth / CurseForge）按 slug 合并为同一节点，按发布时间取较新者；不再按平台拆分多个对话框。

---

## 7. 与现有代码的关系

- **`dmcl-content`**：
  - 新增 Arena 依赖图与差异/ApplyPlan 构建（节点直接保存 `slug` 与 `ProjectVersion`，展示摘要走 `ProjectSummary` 缓存，图模块与元数据缓存复用 `Providers`）；
  - 依赖解析逻辑适配上述规则（按 slug 跨平台合并节点、较新发布时间合并、已安装必需依赖的默认升级判断、可选依赖候选立即解析、改版本可切平台）；
  - `upgrade` 模块只保留“候选项目 → 最新兼容版本”的检查，不再预生成 `UpgradePlan`/清理路径；跨平台同 slug 候选项由统一的图合并。
- **`dmcl` 应用层**：
  - 在 `widgets/content_change` 新增共享对话框组件（供下载页与内容管理页共用，标题由调用方传入）；
  - 删除下载页 `confirm/`、`pending.rs` 及待下载相关状态/按钮/关闭确认；
  - 删除 `upgrade/dialog.rs`，升级确认改走共享对话框；
  - `download_items`/`download_task` 适配统一的 `ApplyPlan`（含成功后清理旧文件、失败回滚新建目标）。
- **配置与首选项**：
  - 删除 `ContentDownloadMode` 类型、`download.content_download_mode` 字段及设置页对应下拉行；
  - 旧配置文件中的 `content_download_mode` 在反序列化时静默接受并忽略，后续保存不再写出（兼容已有配置，避免 `deny_unknown_fields` 导致读取失败）。

---

## 8. 边界情况汇总

- 空 slug：不再作为运行期分支处理；两个平台构造 `ProjectSummary` 时即校验 slug 非空，空 slug 视为无效数据直接跳过/报错，保证图与当前状态拿到的项目都有非空 slug。
- 跨平台同 slug 重复：节点内保存一个选定的平台与版本；同 slug 新候选发布时间更新则替换节点（保留 `NodeId`/入边/根身份并重建出边），否则保持现有节点；显式改版本强制替换并允许切换平台。
- 当前平台识别不到的项目（本地自建、被改动、平台没有的版本）：不计入 `CurrentState.projects`，放入 `unknown_paths`，不删除不覆盖，仅做路径冲突检查。
- 目录形态的资源包/光影没有单文件 SHA1，不参与在线识别与版本差异，按 `unknown_paths` 保留。
- 同节点键多个旧文件（含跨平台同 slug）：只要存在其它平台文件、多个文件或版本不一致，按发布时间比较决定升级/降级，无法判定按 `Replace`；变更成功后清理除目标路径外的同节点键旧文件；目标路径相同则原地覆盖。
- 停用文件（`.disabled`）：识别时照常计入状态；替换后的目标文件名沿用停用状态。
- 已安装依赖的可选升级：钉住版本的必需依赖默认勾选并先解析目标；未钉住的必需依赖与所有可选依赖默认不勾选；取消勾选直接移除节点；后续被其他节点依赖时节点重新出现。
- 移除必需依赖：图上直接删除节点与边，界面由图外父节点 relations 显示缺失并允许恢复。
- 环形依赖：按 4.7 丢弃会成环的新边，保留根可达方向。
- 任务失败/取消：旧文件保持不动，回滚本次新建目标；对话框提交任务后立即关闭，不阻塞后续操作。
