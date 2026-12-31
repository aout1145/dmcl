# dmcl-install

在磁盘上装出一个可玩的 Minecraft 版本：原版、Fabric、Forge、NeoForge、OptiFine，
以及内置补丁（目前是 LWJGL 2.9.x 的中文输入补丁）。
它只负责「创建版本目录、写元数据、安装加载器」这些安装器才负责的事；版本文件规划、
完整性检查、补全与 natives 在 `dmcl-game`，Java 解析与 JRE 安装在 `dmcl-java`。

在 workspace 内依赖 `dmcl-game`、`dmcl-java`、`dmcl-mcmeta`、`dmcl-mcpatch`、
`dmcl-mirror`、`dmcl-download` 和 `dmcl-task`。配置（根目录、下载策略、Java 解析器、JRE 安装位置）由
调用者通过 `InstallOptions` 传入，**这个 crate 不读任何配置文件**。

## 模块布局

```text
vanilla.rs    原版元数据落盘、launcher_profiles.json
loader/       fabric / forge / neoforge / optifine / xforge（Forge 与 NeoForge 共用工具）
patch/        内置补丁表 BuiltinPatch、依赖元数据 PatchMeta 与依赖校验、lwjgl2-ime-fix
spec.rs       顶层任务图 install_task / install_task_with、InstallTask 构图扩展、
              InstallSpec / InstallOutcome / LoaderKind
support.rs    加载器对 MC 版本的支持范围与能否自动安装
update.rs     调整已安装实例的补丁：update_patches_task / update_loaders_task /
              update_loaders_task_with / upgrade_builtin_patches_task
options.rs    InstallOptions
archive.rs    读安装器 jar / zip 内的条目
io.rs         原子写盘（同目录临时文件 + rename）
```

## 设计意图

### 版本级原子安装

`install_task` 先取得实例锁，再校验并占用 `versions/<version_name>`，目录已存在就直接报错，
不碰已有版本。占用成功后才登记回滚，之后任何一步失败或被取消都会删掉本次新建的版本目录，
不让半装版本出现在版本列表里。共享的 `libraries/` / `assets/` 是内容校验过的缓存，不跟着回滚。

### 任务图按阶段组织

安装图按「获取元数据 → 下载游戏文件 → 安装加载器 → 完成」组织，节点之间传递类型明确的
中间值，而不是反复从磁盘猜状态。版本 jar、资源、原版依赖库与当前平台的 natives jar 都只
依赖原版版本 JSON，可以并行；加载器安装也不读写版本 JSON，只产出 patch，最后统一应用并写盘。
客户端 jar 必须在 Forge / NeoForge 的 processor 之前就位，processor 节点会显式依赖它。

### 加载器安装统一为 patch

三种加载器各有自己的安装步骤，但都只**返回 `dmcl_mcpatch::VersionJsonPatch`**，不直接改写
版本 JSON。Forge 与 NeoForge 的安装器档案分别建模；Forge 同时兼容现代式与经典式安装器，
NeoForge 只有现代式。安装器档案里的依赖按精确坐标全量下载，不做启动 classpath 的
最高版本去重，因为 processor 的 classpath 会点名具体版本，同一个 artifact 的多个版本
可能同时被使用。需要跑 processor 时，由安装图按需选择 Java，JRE 下载复用同一份下载
上下文与全局进度。没有加载器的原版安装也会写出一份空 `applied` 的
`.dmcl/patches.json`，让识别流程能直接读到版本 id。

### OptiFine

OptiFine 是叠加在原版或 Forge 上的改造层（旧版用 launchwrapper tweaker，新版是
ModLauncher 转换服务），拆成「下载」与「安装」两个节点：下载依赖版本列表、原版版本
JSON 与共享的 `libraries/`，可以和其它下载并行；安装生成 patch，负责 tweaker、
launchwrapper、classpath 库与主类调整。

没有内置 launchwrapper 的旧版 OptiFine 不自带启动器，官方安装器把要用的
`net.minecraft:launchwrapper:<版本>` 写死在 `optifine/Installer.class` 的常量池里
（1.7 或 1.12 随构建而变）；安装时读取该常量并从 Mojang Maven 下载，不去猜版本号。

1.13 之前的 Forge 仍由 launchwrapper 承载，OptiFine 用 `OptiFineForgeTweaker` 叠加。
1.14.4 F4–1.17 的 Forge 使用 ModLauncher（9.1 之前），转换服务仍从系统 classpath 扫描：
OptiFine 只需作为 `optifine:OptiFine` 库进 classpath，不加 tweaker、不改主类。
1.18 起 ModLauncher 9.1 只从 `<gameDir>/mods` 构建 SERVICE layer，classpath 不再生效；
Dacite 暂不支持自动安装这个组合，安装时直接报错。1.13.x、1.14.4 F2/F3 这类没有
`META-INF/services/cpw.mods.modlauncher.api.ITransformationService` 的 OptiFine
同样会在安装时报错。

### 补丁依赖

加载器与内置补丁都用声明式的 `requires` / `conflicts` 元数据描述依赖，生成
`VersionJsonPatch` 时写进 patch，使安装历史自描述。`PatchMeta` 统一汇总待
校验的补丁，`validate_patch_metas` 对照历史里的原版快照检查；内置补丁始终用较宽
的适用性要求校验，写入 / 复用 patch 时才换成按原版快照算出的具体依赖：

- Minecraft 版本约束与 `released` 发布时间范围；
- 原版 `libraries` 的 Maven 坐标（`group:artifact`）与版本约束；
- 其他补丁是否存在、版本是否满足、是否冲突，以及依赖顺序（稳定拓扑排序）；
- 不满足时返回具体问题并阻止安装 / 更新，不做隐式安装。

加载器对 MC 版本的最低发布时间与互斥关系也放在加载器元数据里：CLI 与加载器选择器共用
这份冲突声明；校验加载器能否用于目标版本时用宽适用性要求，生成或补齐加载器 patch 时则
写入精确的 Minecraft 版本依赖。OptiFine 有 Forge 时额外声明依赖 Forge 补丁，没有 Forge 时
则声明与 Forge 补丁冲突；这既决定生成时的 Forge 模式，也让添加 / 移除 Forge 时自动判断旧
OptiFine patch 是否需要重新生成。

### 内置补丁

内置补丁不是加载器：它们不改加载器选择，也不参与加载器互斥。`BuiltinPatch` 是通用描述：
稳定的 `id`、展示名称与说明、产物版本 `version`、是否默认启用、`requires` / `conflicts`
依赖声明，以及一个返回安装 `Task` 的 `task` 函数。安装与更新流程在启用内置补丁时调用该
函数，把返回的任务按列表顺序放进任务图；任务接收原版版本，自行完成下载库、运行安装器等
副作用，并产出 `VersionJsonPatch`。

`InstallSpec::with_default_builtin_patches` 按版本发布时间预筛选默认开启的内置补丁，安装图
取得原版版本 JSON 后还会检查完整依赖与冲突；默认补丁的任务包了一层降级：依赖或冲突不满足、
安装失败且不是用户取消时记录日志并跳过该补丁，安装继续。`with_builtin_patch` 显式启用的
补丁和更新流程里用户手动启用的补丁不降级，依赖不满足、冲突或失败即报错。更新补丁时，已存 patch 的版本与
内置补丁当前 `version` 相同就复用并补齐依赖元数据，否则重新执行任务；
`upgrade_builtin_patches_task` 检查实例里已启用的内置补丁：版本落后、依赖元数据缺失或不再
适用于当前版本时按原顺序重装 / 补齐 / 移除，供调用方按需静默处理。加载器与内置补丁的 id
是保留标识，用户补丁不能占用（匹配不区分大小写）。

### 中文输入补丁

中文输入补丁（lwjgl2-ime-fix）是内置补丁之一：它不改主类、不改启动参数，只把目标版本里的
LWJGL 2.9.x 换成改写过的副本，让 Windows / Linux 上输入法提交的字符能进游戏。它的适用性
要求声明 `minecraft` 发布时间 2012-01-11 至 2017-09-18（1.1 – 1.12.2），以及原版
libraries 里的 `org.lwjgl.lwjgl:lwjgl` 版本必须为 `2.9.0`、`2.9.1-nightly-20131120`、
`2.9.1`、`2.9.3` 或 `2.9.4-nightly-20150209`。按官方清单，五条版本线的快照起止为：

- `2.9.0`：1.1 至 1.7.2；
- `2.9.1-nightly-20131120`：13w47a 至 1.7.4；
- `2.9.1`：14w02a 至 1.8.2-pre4；
- `2.9.3`：1.8.2-pre5 至 1.8.2-pre6；
- `2.9.4-nightly-20150209`：1.8.2-pre7 至 1.12.2。

17w43a 起改用 LWJGL 3。1.1 之前的版本游戏本身不接收也不显示中文，所以不作为适用范围。

实际生成的 patch 会把具体命中的版本写进自身依赖，而不是保留适用性列表：例如原版是
1.7.10 + LWJGL 2.9.1 时写 `minecraft` 版本 `1.7.10` 与库版本 `2.9.1`；1.8.9 +
LWJGL 2.9.4-nightly 时则写对应的 `1.8.9` 与 `2.9.4-nightly-20150209`，因此不同原版版本
生成的 patch 历史不同。

生成逻辑在上游统一的 installer jar 里，`dmcl-lwjgl2-ime-fix` 在构建时取回并整体嵌入。安装时：

1. 从 installer 的 `install_profile.json` 按目标 LWJGL 版本读取官方输入库清单，同时读取
   `versions/<LWJGL 版本>/version.json` 模板；
2. 把清单里的官方库（类 jar、平台主 jar（如有）与 Linux/Windows 两个 natives jar）下载到
   `libraries/`；
3. 用匹配的 Java 运行 `java -jar <临时 installer jar> --minecraft-dir <root> --lwjgl-version <版本>`，
   由 installer 生成类 jar、平台主 jar（如有）与两个 natives jar，并校验落盘字节；
4. 把模板里的 `libraries` 直接作为 patch 应用的库列表，坐标、路径、`rules` / `natives` / `extract`
   与 `sha1` / `size` 都沿用 installer 内嵌的模板。

模板条目没有下载地址，启动时只做本地校验；`-ime-fix` 放在版本串最末，合并时按版本取高者才会
选中补丁条目。macOS 的 LWJGL 走另一条输入路径，模板里的 `rules` 会把条目挡在 macOS 外。

内置补丁任务依次解析安装器清单、下载所需库并运行安装器，最后由安装器输出决定 patch。

### 自定义安装步骤

`install_task` 之外提供构图期扩展：`InstallTask::new(options, spec)` 先建好标准安装步骤，
每次 `InstallTask::extend(|graph| -> Handle<()>)` 接收一个扩展闭包，返回的句柄自动并入
「完成」节点依赖并交还调用方，便于后续扩展依赖前一个扩展；`install_task_with` 是追加单个
扩展的便捷入口。`InstallGraph` 暴露 `step` / `add`、`created`（版本目录已创建）、
`validated`（补丁依赖校验通过）、共享的 `downloads` 下载上下文与 `options`，让自定义任务
复用同一张图、同一把实例锁、下载进度与失败回滚；扩展声明的步骤排在「完成」之前，自定义
任务只能写 `versions/<version_name>/` 内。

### 加载器支持范围

`LoaderKind::availability` 只按 MC 版本的发布时间判断三种状态：不支持的隐藏、支持但
不能自动安装的置灰、可以自动安装。发布时间由调用方从版本清单传入，预发布版和快照因此
和正式版落在同一条时间轴上，不需要解析版本号。1.6 之前的 Forge / OptiFine 是旧式文件
覆盖安装，没有可自动执行的安装器，因此即使加载器自身支持也只会返回「不能自动安装」。

### 调整已安装实例的补丁

`update_patches_task` 只支持由 Dacite 安装的实例：`.dmcl/patches.json` 里保存原版快照与
按顺序排列的 patch。任务先按统一元数据校验 Minecraft、libraries 与补丁间依赖并稳定
排序，再以该快照为基底重建：加载器与内置补丁复用版本一致的已存 patch 并补齐依赖元数据，
新增或版本变化时重新安装；其余 patch 原样应用，不再适用于当前版本的内置补丁直接移除。
OptiFine 的 Forge 依赖变化时也会重新生成。`update_loaders_task` 是只调整加载器的变体：
保留现有 patch 的顺序，只增删 / 更新加载器项，新加载器插入到最后一个加载器之后（没有加载器
时放在最前）。`update_loaders_task_with` 允许调用方通过 `UpdateGraph` 追加与加载器安装
并行的自定义任务（共享实例锁、下载上下文与进度），追加句柄并入「完成」节点依赖，追加
任务失败时不写回新的版本 JSON 与补丁历史。更新任务先取得实例锁再读取历史并构图，保证与
后台静默任务和启动链串行。
任务写版本 JSON 与 `.dmcl/patches.json`，库文件继续作为共享缓存保留；两个文件都通过临时文件
加 `rename` 原子写入，第二个文件写入失败时会把第一个恢复成旧内容。

### 安装参数

`InstallOptions` 包含根目录、游戏文件选项、Java 解析器与 JRE 自动安装策略。安装器 processor
需要 Java 时先让解析器找现有 Java，找不到再按版本要求下载 JRE；JRE 的组件选择、下载与
展开在 `dmcl-java`，`dmcl-install` 只知道装到哪个 runtime 根目录。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 版本规划、完整性与 natives：[crates/dmcl-game/README.md](../dmcl-game/README.md)
- Java / JRE：[crates/dmcl-java/README.md](../dmcl-java/README.md)
- 元数据、地址与镜像：[crates/dmcl-mcmeta/README.md](../dmcl-mcmeta/README.md)
- 并发下载与校验：[crates/dmcl-download/README.md](../dmcl-download/README.md)
- 启动流程：[crates/dmcl-launch/README.md](../dmcl-launch/README.md)
