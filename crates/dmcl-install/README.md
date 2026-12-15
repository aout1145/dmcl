# dmcl-install

在磁盘上装出一个可玩的 Minecraft 版本：原版、Fabric、Forge、NeoForge、OptiFine，
以及 LWJGL 2.9.x 的中文输入补丁。
它只负责「创建版本目录、写元数据、安装加载器」这些安装器才负责的事；版本文件规划、
完整性检查、补全与 natives 在 `dmcl-game`，Java 解析与 JRE 安装在 `dmcl-java`。

在 workspace 内依赖 `dmcl-game`、`dmcl-java`、`dmcl-mcmeta`、`dmcl-mirror`、
`dmcl-download` 和 `dmcl-task`。配置（根目录、下载策略、Java 解析器、JRE 安装位置）由
调用者通过 `InstallOptions` 传入，**这个 crate 不读任何配置文件**。

## 模块布局

```text
vanilla.rs    原版元数据落盘、launcher_profiles.json
loader/       fabric / forge / neoforge / optifine / xforge（Forge 与 NeoForge 共用工具）
              lwjgl2-ime-fix（中文输入补丁：替换 LWJGL，不是加载器）
spec.rs       顶层任务图 install_task、InstallSpec / InstallOutcome / LoaderKind
support.rs    加载器对 MC 版本的支持范围与能否自动安装
update.rs     调整已安装实例的加载器：update_loaders_task / LoaderUpdate
options.rs    InstallOptions
archive.rs    读安装器 jar / zip 内的条目
io.rs         安全写盘（先建父目录）
```

## 设计意图

### 版本级原子安装

`install_task` 先校验并占用 `versions/<version_name>`，目录已存在就直接报错，不碰已有版本。
占用成功后才登记回滚，之后任何一步失败或被取消都会删掉本次新建的版本目录，不让半装版本
出现在版本列表里。共享的 `libraries/` / `assets/` 是内容校验过的缓存，不跟着回滚。

### 任务图按阶段组织

安装图按「获取元数据 → 下载游戏文件 → 安装加载器 → 完成」组织，节点之间传递类型明确的
中间值，而不是反复从磁盘猜状态。版本 jar、资源、原版依赖库与当前平台的 natives jar 都只
依赖原版版本 JSON，可以并行；加载器安装也不读写版本 JSON，只产出 patch，最后统一应用并写盘。
客户端 jar 必须在 Forge / NeoForge 的 processor 之前就位，processor 节点会显式依赖它。

### 加载器安装统一为 patch

三种加载器各有自己的安装步骤，但都只**返回 `dmcl_mcpatch::VersionJsonPatch`**，不直接改写
版本 JSON。Forge 与 NeoForge 的安装器档案分别建模；Forge 同时兼容现代式与经典式安装器，
NeoForge 只有现代式。需要跑 processor 时，由安装图按需选择 Java，JRE 下载复用同一份下载
上下文与全局进度。没有加载器的原版安装也会在写盘前把原版文档记为 `dmcl-patches[0]`，让
识别流程能直接读到版本 id。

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

### 中文输入补丁

中文输入补丁（lwjgl2-ime-fix）不是加载器：它不改主类、不改启动参数，只把目标版本里的 LWJGL 2.9.x 换成改写
过的副本，让 Windows / Linux 上输入法提交的字符能进游戏。可用性以 `dmcl-patches[0]`
里的 `org.lwjgl.lwjgl:lwjgl` 版本为准，只接受 `2.9.1` 与 `2.9.4-nightly-20150209`；
界面上的粗筛另外按发布时间把范围圈在 1.7.5–1.12.2。

类修补必须写进官方 jar 的副本（`META-INF/MANIFEST.MF` 标了 `Sealed: true`），所以安装时用补丁 jar 覆盖
同名条目；Linux natives 把 `liblwjgl*.so` 里 `XSetLocaleModifiers("@im=none")` 的参数抹成空串；
Windows natives 追加两个辅助 DLL（`lwjgl2_ime_fix.dll` / `lwjgl2_ime_fix64.dll`）。补丁 jar 与
辅助 DLL 由 `dmcl-lwjgl2-ime-fix` 提供：它在构建时按 crate 版本对应的 release tag 从 GitHub
取回并校验，离线时可用 `DMCL_LWJGL2_IME_FIX_DIR` 指向本地目录。三个产物按 Maven 坐标写进
`libraries/`：补丁条目的坐标在版本段后追加 `-<补丁版本>-ime-fix`，类 jar 与两个 natives jar
分别写到 `lib_name_to_path(name)`、`lib_name_to_path("<name>:natives-linux")` 与
`lib_name_to_path("<name>:natives-windows")`，`downloads.classifiers` 同时填上
`natives-linux` 与 `natives-windows`。`-ime-fix` 必须放最末，合并时按版本取高者才会选中补丁
条目；写成 `…-ime-fix-<补丁版本>` 会被当成预发布，反而低于上游版本。`rules` 沿用官方条目，
`sha1` / `size` 按实际生成的字节计算；产物没有下载地址，启动时只做本地校验。macOS 的 LWJGL
走另一条输入路径，补丁不处理它：按 README 仍生成文件，但官方 rules 会把条目挡在 macOS 外。

安装图里拆成「解析 LWJGL 版本 → 并行下载三个官方 jar → 并行生成三个产物 → 合成 patch」，
类补丁的下载 / 重打包与两个 natives 的下载 / 改写互不等待，最后一步只做合并。

### 加载器支持范围

`LoaderKind::availability` 只按 MC 版本的发布时间判断三种状态：不支持的隐藏、支持但
不能自动安装的置灰、可以自动安装。发布时间由调用方从版本清单传入，预发布版和快照因此
和正式版落在同一条时间轴上，不需要解析版本号。1.6 之前的 Forge / OptiFine 是旧式文件
覆盖安装，没有可自动执行的安装器，因此即使加载器自身支持也只会返回「不能自动安装」。

### 调整已安装实例的加载器

`update_loaders_task` 只支持由 Dacite 安装的实例：版本 JSON 的 `dmcl-patches[0]` 是原版快照，
其后是加载器 patch。任务以该快照为基底重建整组加载器：未变化的加载器复用已存 patch，
新增或换版本的重新安装；自定义（非加载器）patch 原样保留，先于加载器应用。加载器统一按
Forge、Fabric、NeoForge、OptiFine、中文输入补丁的顺序重排，OptiFine 在 Forge 是否存在变化时也会重新生成。
只写版本 JSON，库文件继续作为共享缓存保留。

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
