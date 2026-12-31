# dmcl-content

本地内容扫描、在线内容提供方（Modrinth 与 CurseForge）、已装内容识别、统一的内容更改
模型（当前状态 + 需求依赖图 → 差异与执行计划）与升级检查。负责把内容目录里的内容文件解析
成展示信息、按哈希在线反查版本，计算新安装 / 升级 / 降级 / 依赖补齐要下载的目标路径与待
清理旧文件，或检查本地内容的最新兼容版本；不读配置文件，也不写盘。

内容目录和内容提供方都由调用方传入；本地元数据只用于展示。所有实现模块都是私有的，
公开接口只在 crate 根导出：调用方统一通过 `Providers` 与 `ProviderId` / `ProjectRef`
访问在线来源。

## 模块布局

```text
src/
  model.rs        跨源类型：ProviderId / ContentType / Loader / ProjectRef / VersionSummary /
                  ProjectVersion / Relation，以及模型上的兼容性、版本标签、同版本判断和条目名匹配
  provider/
    mod.rs        Providers（按 ProviderId 分发、跨源批量）、内部的查询 / 识别 trait、
                  ProviderOptions 与查询类型；GET / HEAD 取数走 Source 的响应缓存
    curseforge.rs CurseForge API、Murmur2 指纹、classId / modLoaderType 映射
    modrinth.rs   Modrinth API、wire 类型转换、版本级依赖归一
  local/
    mod.rs        LocalContent / LocalEntry、内容目录扫描、文件哈希复用
    mods/         mods/ 扫描、并行解析、各加载器元数据
    packs/        resourcepacks/ 与 shaderpacks/ 扫描，zip 或目录
  installed.rs    InstalledContent：本地内容文件与在线识别结果
  change/
    mod.rs        统一内容更改模型的对外导出
    state.rs      ChangeContext / ChangeRoot / CurrentState / Installed / InstalledFile /
                  ChangeAction：扫描与差异判定
    graph.rs      Node / Candidate / NodeId / DesiredGraph：Arena 节点、依赖边与裁剪
    plan.rs       ApplyPlan：目标路径、冲突检查与清理列表
    session.rs    ChangeSession：打开、依赖解析、图编辑与待选重算
  upgrade.rs      升级检查：UpgradeContext、检查单候选并汇总根项目的关键兼容版本候选
```

## 约定

- **身份是「提供方 + 平台项目 id」**：`ProjectRef { provider, id }`。每个项目按它自己的
  提供方查询版本，不做跨平台 id 映射。
- 平台差异只出现在 `provider/` 的实现里，具体平台类型和查询 / 识别 trait 都是 crate 内部
  实现；对外统一是 `Providers` 与 `model.rs` 的类型。`Providers::new(source, configured_key)`
  注册 Modrinth，并在有可用 CurseForge key 时注册 CurseForge；`Providers::ids()` 返回已注册
  来源（按注册顺序）。按 `ProviderId` 的查询方法在未注册时返回错误，`version_page_url`
  返回 `None`，`identify` 忽略未注册或不关注的来源。
- 内容类型 `ContentType` 含模组、资源包、光影包与整合包；整合包只用于在线浏览与选择，不是
  实例内容目录类型，本地内容扫描会拒绝它。Modrinth 用 `project_type=modpack`、CurseForge 用
  `classId=4471` 检索整合包；模组与整合包按加载器筛选和判断兼容性。
- 平台项目页链接、版本详情页链接（`Providers::version_page_url`）、内容类型映射、分页和
  排序都由实现自己处理。`Providers::options(provider, kind)` 一次返回 `ProviderOptions`
  （类别、加载器、排序项，各自带 id 与中文展示名）；排序项第一项是该平台的默认排序，
  `SearchQuery::sort` 传排序 id，空字符串也走默认排序。Modrinth 提供相关度（默认）/ 下载量 /
  最近更新 / 最新发布，CurseForge 提供热门（默认）/ 精选 / 最近更新 / 名称 / 下载量。
- CurseForge 需要 API key：编译时读取 `DMCL_CURSEFORGE_API_KEY` 作为内置值，调用方也可以
  传入自定义 key；`effective_api_key` 统一处理配置值优先与内置值回退。API 请求和文件下载
  （`x-api-key`）共用同一个 key；下载请求头通过 `Providers::download_headers(provider)`
  查询，由调用方附加到下载项。识别用 Murmur2 指纹
  （去掉空白字节、seed 1，按 u32 的小写十六进制与平台交换）。
- `Providers::modpack_icon(provider, archive, name)` 为本地整合包识别并下载平台项目图标：
  Modrinth 用归档 SHA1 查 `/version_file` 再取项目图标；CurseForge 按整合包名称搜索
  `classId=4471` 的项目并取 Logo。无法识别或没有图标时返回 `None`，由调用方回退。
- 各平台在自己的实现里维护加载器 id 到展示名的映射（统一小写，未知 id 回退原文）；
  本地 `Loader` 枚举到 `LoaderTag` 的转换由 `provider/mod.rs` 的 `From<Loader>` 完成，
  查询筛选仍传字符串 id。
- 本地扫描通过 `LocalContent::scan(content_dir, kind)` 直接传入已解析好的内容目录（如
  `.../mods`）；游戏目录由调用方用 `ContentType::dir()` 拼接。`ContentType::matches_entry_name`
  统一判断内容目录里的顶层条目名是否可能是该类内容，`LocalContent::disabled()` 供界面标记
  停用状态。`ContentType::uses_loader()` 区分需要加载器筛选与兼容性判断的类型（模组、整合包）。
  整合包没有内容目录，对 `ContentType::dir()` 与 `ContentType::matches_entry_name()` 调用会
  panic。本地解析只读展示字段（名字、版本、描述、图标、加载器），不解析依赖、冲突、作者或
  许可证。本地元数据里的加载器用 `Loader` 枚举；在线模型的加载器用
  `LoaderTag { id, name }`，id 保留平台原始值（如 `fabric` / `neoforge` 或未知新加载器），
  name 为友好展示名、未知 id 回退原文。类别同样用 `Category { id, name }`：Modrinth 与
  CurseForge 都在各自实现里把类别名映射成中文，未收录的类别回退为平台原文。
- 没有 Forge 系元数据的 jar，如果注册了 FML 服务（`ITransformationService` / `IModLocator` /
  `IDependencyLocator`）或带 `TweakClass` / `FMLCorePlugin` 清单标记，也按 Forge 识别，
  显示名取文件名、不设 modId。OptiFine 单独处理：按 jar 内容识别，名称固定 `OptiFine`，
  版本取 `Config.class` 常量池里的 `OptiFine_<版本>`，图标用内置 logo，modId 记为
  `optifine`，不采信 `mods.toml` 里固定的 `1.0.0`；只有注册了 FML 服务、或 1.12 及更早
  的 coremod 标记才标成 Forge，不支持 Forge 的版本（如 1.13.2）只显示名称、版本和图标。
- 一个 jar 可以有多份元数据（multi-loader）；打不开或解析失败的 jar 也会返回，元数据为空。
  文件较多时在阻塞线程池内按文件分片并行解析，返回顺序与文件名排序一致。
- 扫描时计算 SHA1，并复用 `dmcl-cache` 的进程级文件摘要缓存（以路径、大小和修改时间校验，
  文件消失或读取失败时清理条目）。在线识别由
  `Providers::identify(&[ProviderId], &[PathBuf])` 完成：只查询传入的内容源，各平台自己决定
  需要的哈希（Modrinth 用缓存的 SHA1 调 `/version_files`，CurseForge 用缓存的 Murmur2 指纹
  调 `/fingerprints`），返回每个路径按注册顺序排列的 `Vec<IdentifiedVersion>`；单个来源失败
  不影响其它来源，空平台列表或空路径返回空结果。文件监听收到内容目录变化后调用
  `dmcl_cache::FILE_HASH_CACHE.invalidate_changed(&paths)`，只丢弃元数据已变化的路径；
  下载替换目标文件时先无条件失效旧摘要，校验通过后再记录新摘要。内容管理页 / 下载页的
  watcher 都走同一校验失效入口。GET / HEAD 请求需要最新结果时可用
  `RequestOptions::without_cache()` 绕过响应缓存，不读也不写回；POST 始终不经过缓存。
  识别结果只带项目归属、平台版本 id 与可选版本号（`IdentifiedVersion`），不解析依赖、
  发布时间和文件列表；
  CurseForge 没有独立版本号，`version` 为空且不回退文件名。展示再按平台各取所需，不丢掉
  其它平台的结果。
- 在线接口取数统一走 `dmcl-mirror::Source` 提供的进程级响应缓存（实现在 `dmcl-mirror`），
  仅 GET / HEAD 请求经过缓存，POST 等其他方法始终直接请求网络；缓存保存原始响应（状态码、
  响应头 + 响应文本）并在解析 JSON 时复用，成功后共享给所有页面与提供方。响应策略由
  `http-cache-semantics` 按单用户客户端缓存判定，遵守 `Cache-Control`、`Expires`、`Age`、
  `Vary`：服务端新鲜度优先但最多保留 5 分钟，响应没有 `Cache-Control` 与 `Expires` 时按本地
  5 分钟缺省缓存；过期且带 `ETag` / `Last-Modified` 时发送条件请求，`304` 合并响应头并复用旧
  正文，不可缓存响应清除旧条目。同一键的并发请求合并为一次加载，等待者复用成功响应或失败
  结果；响应缓存按 LRU 淘汰，同时限制 512 条与 16 MiB 总字节预算。`latest_version` 拿到列表
  里选中的版本后，会把对应详情响应通过 `Source::remember_json` 写回本地 5 分钟有效的合成
  缓存条目，随后的 `version` 调用不再请求一次。
- `Providers::versions(&[(project, version_id)])` 是 `Providers::version` 的批量方法，按
  (项目, 版本 / 文件 id) 批量取完整版本（含依赖），返回以请求对为键的表；任一版本不存在
  或不属于对应项目时整体返回错误。默认按批并发调用 `version`，CurseForge 覆盖为批量文件
  接口并分批请求；供整合包解析一次查询大量 CurseForge 文件信息。
- 项目摘要带平台类别 (`Category`) 和支持的加载器 (`LoaderTag`)，都同时携带 id 与展示名：
  Modrinth 从搜索命中的 `categories` 按已知类别表拆出类别与加载器 id，类别映射为中文展示名，
  未知标签按加载器 id 原样保留；项目详情直接读 `loaders`。CurseForge 的类别保留数字类别 id
  并把接口返回的英文 `name` 映射成中文，加载器读 `latestFilesIndexes` 的 `modLoader`，
  生成小写加载器 id。
- `Providers::game_versions(&project)` 返回项目支持的 Minecraft 游戏版本列表：Modrinth 读项目
  详情的 `game_versions`，CurseForge 读 `latestFilesIndexes` 里的 `gameVersion`。版本列表
  只用于展示和选择，`Providers::version_summaries(&project, filter)` 返回不含依赖关系的
  `VersionSummary`；点击安装某个版本时用 `Providers::version(&project, version_id)` 取包含
  依赖的完整 `ProjectVersion`（由摘要和 `relations` 组成）。`Providers::latest_version`
  在当前游戏版本与加载器下先取最新正式版，没有就回退测试版、内测版；平台实现在一次请求内
  完成渠道选择并在渠道内按发布时间保留最新一项（不依赖平台返回顺序）。
  `VersionSummary::version` 是平台真实版本号（Modrinth 取 `version_number`），平台没有独立
  版本号时为空（CurseForge 不回退文件名）；`VersionSummary::display_name` 保存平台提供的
  可读标题，Modrinth 取版本的 `name`，CurseForge 取文件的 `displayName`，缺失时才回退文件名。
  `VersionSummary::is_compatible` 判断游戏版本与加载器兼容性，`VersionSummary::label` 给出
  版本展示回退规则，`IdentifiedVersion::matches` 优先按平台版本 id、其次按可选版本号判断
  是否已是最新。`Providers::projects` 按提供方并发批量取项目摘要，有内容源未注册或请求
  失败时返回错误。依赖关系映射成
  `Relation { project, version, kind }`：`Required` / `Optional` / `Incompatible` /
  `Bundled` 原样保留，具体怎么用由调用方决定；依赖解析只自动处理 `Required` 并跳过
  `Bundled`。Modrinth 的版本级依赖在解析单个版本时用 `/v2/versions?ids=` 批量补出项目 id；
  Modrinth 关系补全的批量查询按批分块避免 URL 过长。
- **统一内容更改由 `change` 负责**：`ChangeSession::open` 传入内容目录、实例游戏版本与
  加载器、根项目（摘要 + 版本摘要），扫描 `CurrentState`（按非空 slug 跨平台聚合已装文件，
  摘要与其他平台识别复用 `Providers` 缓存），建立 `DesiredGraph` 并解析依赖。图节点由 Arena
  持有，只保存 `slug`、完整 `ProjectVersion` 和用 `NodeId` 表示的依赖边；展示用
  `ProjectSummary` 留在图外摘要缓存。各提供方构造 `ProjectSummary` 时校验 `slug` 非空。
  依赖解析：必需依赖缺失时自动加入；已装必需依赖在关系钉住版本且目标版本不同时默认加入，
  否则保持当前版本；可选依赖解析具体版本后进入待选列表，每次图变化后从现存节点重算。图
  操作按进入节点的现有关系先建入边再展开必需依赖，成环的边不建；删除或替换版本后按可达性
  稠密裁剪并重映射 `NodeId`。差异动作区分新增 / 升级 / 降级 / 替换，升级与降级按版本
  `published` 比较，相同或未知回退为替换。`ApplyPlan::build` 生成待下载目标与成功后清理的
  旧文件，校验目标重名、旧文件清理冲突、覆盖无法识别的文件与已有文件，并沿用旧文件停用
  `.disabled` 状态；`ChangeSession` 同时保存显式改版本（可切换平台）与移除节点的操作入口。
  必需或可选依赖的请求 / 数据错误会返回错误，由界面整框提示并允许重试；仅没有兼容当前游戏
  版本与加载器的版本时不报错，供界面显示「无兼容版本」。
- 升级检查由 `upgrade` 负责：`check_candidate(context, candidate, latest)` 检查单个本地候选，
  按实例游戏版本与加载器取最新兼容版本（`latest` 已查到时可传入直接复用），返回根项目候选
  （`ProjectSummary` + `VersionSummary`）；`collect_upgrades` 汇总候选并拼出逐项错误。它不
  再解析依赖或生成升级计划，跨平台同 slug 候选合并、目标路径与清理统一交给 `ChangeSession`。
- 两个平台的版本列表都在本地按发布时间从新到旧排序，不依赖 API 返回顺序。
- 资源包和光影可以是 zip 或未打包目录：名称取文件 / 目录名（去掉 `.disabled` 和 `.zip`），
  图标取根目录的 `pack.png`，资源包再读 `pack.mcmeta` 的描述（文本组件摊平成纯文本）。
  本地内容的名称去掉 `§` 旧版格式码；资源包描述也去掉格式码。光影没有统一元数据，
  只显示名称和图标。目录包没有单文件 SHA1，不做在线识别。
- `.disabled` 文件照常扫描和识别，`LocalContent::disabled()` 供界面标记停用状态。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 文件摘要缓存：[crates/dmcl-cache/README.md](../dmcl-cache/README.md)
- HTTP 响应缓存与取数：[crates/dmcl-mirror/README.md](../dmcl-mirror/README.md)
