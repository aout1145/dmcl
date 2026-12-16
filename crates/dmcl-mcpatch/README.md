# dmcl-mcpatch

Dacite 的加载器 patch、补丁依赖与安装历史。Mojang 的元数据停在 `dmcl-mcmeta`；这里只放
Dacite 自己加的那一层。版本 JSON 保持标准 Minecraft 格式，安装历史单独存放。

## 职责

- **patch 文档**（`VersionJsonPatch`）：一次要做的版本改动，包含稳定的 `id`、展示用的
  `name`、库、主类、启动参数、tweaker，依赖与冲突声明 `requires` / `conflicts`，以及只用于
  显示的 `type` / `releaseTime`。`id` 用来区分与匹配 patch，`name` 不参与匹配。解析严格，
  未知字段直接报错。
- **补丁依赖**（`deps.rs`）：声明对 Minecraft 版本 / 发布时间、原版 libraries 与其他补丁的
  要求；统一对照原版快照校验并给出问题列表，补丁间依赖还负责稳定拓扑排序。
- **应用规则**（`patch.rs`）：把 patch 按顺序叠加到原版版本 JSON，产出最终文档和对应的
  `PatchHistory`；同键 + 同 rules 的库按 maven 版本号高者胜出，版本相同或无法比较时以
  **后应用的 patch** 为准，不同 rules 的变体共存。
- **安装历史**（`history.rs`）：原版快照与已应用的 patch 写进
  `versions/<name>/.dmcl/patches.json`，带 `format` 版本字段；先校验 `format`，再严格解析其余
  字段；文件不存在表示不是 Dacite 安装的版本。
- **版本文档**（`version.rs`）：读取 `versions/<name>/<name>.json`，沿 `inheritsFrom`
  合并原版字段；历史只属于叶子版本自己的 `.dmcl/`，读不出来时记入原因，不阻止启动。

## 文件布局

```text
src/lib.rs       公开类型与模块入口
src/deps.rs      依赖 / 冲突声明、Minecraft 与 libraries 校验、补丁排序
src/patch.rs     VersionJsonPatch、build_version 与参数 / tweaker 合并
src/history.rs   PatchHistory、历史文件路径与读取、格式版本检查
src/version.rs   版本 JSON 读取与继承链解析
```

## 设计意图

### 历史放在 `.dmcl/patches.json`

版本 JSON 只保留已经应用好的标准 Minecraft 文档，启动游戏不依赖 Dacite 私有字段。原版快照
与 patch 列表属于可丢弃的安装元数据，放在 `versions/<name>/.dmcl/patches.json`：

```json
{
  "format": 1,
  "base": { "id": "1.20.1", "libraries": [] },
  "applied": [{ "id": "forge", "name": "Forge", "version": "47.2.0" }]
}
```

`format` 只用于大版本迁移；nightly 的结构变化直接靠严格解析失败暴露，历史不可用时不影响
版本 JSON 读取与游戏启动，调用方提示后按库信息识别加载器。写出的 patch 列表按应用顺序排列，
历史不再合并继承链。

### 为什么不放在 dmcl-mcmeta

`dmcl-mcmeta` 的定位是「Minecraft 是什么」：版本文档、清单、资源索引、镜像与布局。
`VersionJsonPatch` 与安装历史是 Dacite 自己的约定，不属于任何 Mojang 文档；独立 crate 后，
`dmcl_mcmeta::vanilla::VersionJson` 只映射 Mojang 的字段，不会混入启动器私有结构。

### patch 与应用

加载器不改写版本 JSON，而是产出 `VersionJsonPatch`，由安装流程最后一步统一应用。这样安装图
里的各个加载器步骤可以并行，也不会互相看到对方改到一半的文档。

### 补丁依赖

每个 patch 的 `requires` / `conflicts` 是扁平数组，用 `kind` 区分目标：

```json
{
  "requires": [
    { "kind": "minecraft", "version": { "min": "1.20", "max": "1.21" } },
    { "kind": "minecraft", "released": { "since": "2023-06-12", "until": "2023-06-13" } },
    {
      "kind": "library",
      "name": "org.lwjgl.lwjgl:lwjgl",
      "version": ["2.9.1", "2.9.4-nightly-20150209"]
    },
    { "kind": "patch", "id": "forge", "version": "1.20.1-47.2.0" }
  ],
  "conflicts": [{ "kind": "patch", "id": "fabric" }]
}
```

`version` 是统一的版本约束：字符串表示精确版本，数组表示允许列表，对象
`{ "min": "...", "max": "..." }` 表示 `min` 含、`max` 不含的范围，且范围对象只接受这两个
字段；省略表示任意版本。
Minecraft 也允许 `version` 范围，但快照、预发布版和远古版本的版本号不一定能按版本号比较，
跨较大范围时建议改用 `released` 发布时间范围。`released` 的 `since` / `until` 都是闭区间。

`libraries` 依赖只对照历史里的原版快照 libraries 判断，按 `group:artifact` 匹配坐标，任一
匹配条目满足版本条件即可；其他补丁提供的库用补丁间依赖表达。补丁间依赖要求目标补丁存在且
版本满足，并按稳定拓扑顺序把依赖排在依赖者之前。依赖不满足、冲突或循环都返回具体问题，由
调用方阻止安装 / 更新。

### 同版本覆盖

加载器需要替换同一个库的实现却沿用上游坐标时（例如替换 `lwjgl` / `lwjgl-platform`
的实现），版本号不会变，胜负由应用顺序决定：后应用的 patch 胜出。坐标完全相同时
两条条目按字段合并，胜出方已给的字段优先，落败方只补空缺（`classifiers` 与
`natives` 按 key 逐个补），因此补丁只写当前平台的分类器也能保留其它平台的分类器。

### 继承链

`read_resolved_version_json` 沿 `inheritsFrom` 从根祖先逐层合并到叶子，复用
`dmcl_mcmeta::vanilla::VersionJson::merge`；完全解析后清空 `inheritsFrom`，没有 `jar` 时
回退到根祖先的版本名。

## 相关文档

- 原版元数据与目录布局：[crates/dmcl-mcmeta/README.md](../dmcl-mcmeta/README.md)
- 谁产出 patch：[crates/dmcl-install/README.md](../dmcl-install/README.md)
- 谁读取 patch 识别加载器：[crates/dmcl-game/README.md](../dmcl-game/README.md)
- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
