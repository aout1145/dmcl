# dmcl-game

一个已安装 Minecraft 版本的领域对象与文件物化：版本引用 / 解析、文件规划、完整性检查、
补全缺件、natives 下载与解压。

在 workspace 内依赖 `dmcl-mcmeta`、`dmcl-mcpatch`、`dmcl-mirror`、`dmcl-download` 和
`dmcl-task`。配置（下载源、并发策略、是否跳过音乐）由调用者通过 `GameFilesOptions` 传入，
**这个 crate 不读任何配置文件**。

## 模块布局

```text
version.rs    VersionRef / ResolvedVersion / resolve_version
detect.rs     从 .dmcl/patches.json / libraries / 主 jar 识别 Minecraft 版本与加载器
class_parse.rs 从 jar 条目读取 class 常量池字符串
options.rs    GameFilesOptions、download_planned
plan.rs       纯函数规划：这个版本需要哪些文件
integrity.rs  完整性检查：完整吗？缺什么？
ensure.rs     ensure_files / ensure_client_jar / ensure_libraries / ensure_assets / ensure_asset_index
natives.rs    按 os / arch 下载并解压 natives；extract_natives 只解压本地已有的 jar
extract.rs    薄 extract_zip（zip 9 的安全解压）
instance_lock.rs 进程内实例级互斥锁与对应的任务图入口
```

## 设计意图

### 版本描述不内嵌资源索引

`ResolvedVersion` 只保存版本引用、已合并的原版文档与 `.dmcl/patches.json` 历史（及读取失败
原因）；资源索引是独立文档，可能不存在、未下载或已损坏，因此由完整性检查 / 补全流程按需
读取。只看 Java 版本等信息的调用方不必为几 MB 的索引付 I/O 成本。

### 规划与下载分离

「这个版本由哪些文件组成」是纯函数，输入版本字段，输出待检查 / 下载的文件列表。规划阶段
的 URL 是真实地址，真正下载时才按 `dmcl_mirror::Source` 展开候选地址。这样安装、启动与
加载器安装可以复用同一套规划，也可以只取其中一部分。启动 classpath 用 `plan_libraries`
对同键库取版本最高者；安装器 processor 的 classpath 点名具体版本，依赖用
`plan_libraries_all` 保留全部声明坐标。

资源对象的落盘位置由索引本身决定：`virtual` 索引（如 `legacy`）铺到
`assets/virtual/<id>`，`map_to_resources` 索引（pre-1.6）铺到根目录的 `resources`，其余
索引用 `assets/objects`。旧版游戏和 launchwrapper 只认 `resources`，不能只下到 objects。

### 完整性与补全

`check_integrity` 只回答「完整吗？缺什么？」，不下载任何东西，也不检查 natives（natives
取决于启动时选中的 JVM 架构）。它通过 `dmcl-download` 的并发文件检查复用进程内摘要缓存：
同一路径在大小与修改时间未变时不会重复读取和哈希。`ensure_files` 一次补齐整个版本，已存在
文件跳过，不删除额外文件；安装流程需要拆分步骤时，可以分别使用客户端 jar、依赖库、资源等
入口，它们共享同一套规划与下载逻辑。

### natives

`ensure_natives` 按给定 os / arch 下载分类器 jar 并解压到 `dmcl_mcmeta::layout::natives_dir`
约定的目录。没有下载地址的 jar（安装器或补丁在本地生成）只校验本地文件，缺失或内容
不符时直接报错，不静默跳过；文档里连 `path` 都没给的条目不进入计划。`extract_natives`
跳过下载，只解压本地已有的 jar，缺失的 jar 跳过并记日志，由调用方决定是否当成失败。
同键的 classpath 库与当前平台 natives 版本不一致时记一条警告，只提示、不改选择。
解压使用安全实现，不创建符号链接。

### 实例级锁

`InstanceLock` 按 `(root, 版本名)` 在进程内串行化同一实例上的安装、更新、启动与实例配置
写入。任务图把获取 / 持有锁作为第一个节点，后续任务依赖它，锁的克隆随任务图结束全部释放。
这样后台补丁任务、实例设置页的加载器 / 补丁更新、`.dmcl/dmcl.json` 的读取时自动修复 /
编辑与启动链不会同时读写同一实例；启动链也会在锁上等待后台或手动更新完成。

### 版本与加载器识别

`detect_version` 回答「这个实例是什么版本、装了哪些加载器」。识别结果只用于展示，字段都
可以为空：优先读 Dacite 写入的 `.dmcl/patches.json`，没有历史或历史无法解析时回退到分析
`libraries` 的 maven 坐标（历史错误由启动链与加载器页提示），再用 FML 启动参数补齐加载器
版本，仍拿不到 Minecraft 版本才读主 jar。版本类型直接取版本 JSON 的 `type` 字段
（release / snapshot / old），识别不出时为 `None`。旧版本的显示标签
（`1.0.0`、`Alpha v1.2.6`、`Classic 0.0.13a`、`Infdev`）保持 jar 里的写法，不映射成官方
清单 id；无法从 jar 确定到具体构建时返回 `None`。jar 读取失败只代表识别不出，不影响实例
本身的读取。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 元数据、地址与镜像：[crates/dmcl-mcmeta/README.md](../dmcl-mcmeta/README.md)
- 并发下载与校验：[crates/dmcl-download/README.md](../dmcl-download/README.md)
