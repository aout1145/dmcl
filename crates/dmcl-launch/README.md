# dmcl-launch

Java 选择、命令行生成、启动与状态监控。

在 workspace 内依赖 `dmcl-account`、`dmcl-game`、`dmcl-java`、`dmcl-mcmeta`、
`dmcl-mcpatch` 和 `dmcl-task`。它**不依赖 `dmcl-install`**，也**不读全局配置**：账户来源、
版本引用、Java 解析器、JVM 兼容性、文件完整性、内存偏好、窗口 / 快速游玩 / 附加参数、
进程工作目录、优先级与显卡偏好全部由调用者传入。

## 模块布局

```text
memory.rs     MemoryOptions（用户偏好）、MemorySize（确定值）与自动分配
arguments.rs  GameLaunchOptions、generate_arguments、GenerateArgsTask
java.rs       JvmCompatibility、SelectJavaTask
files.rs      GameIntegrity、文件 / natives 准备任务
chain.rs      LaunchChainOptions、读取版本 / 登录任务、launch_chain
monitor.rs    ProcessOptions、会话日志、GameSession、游戏进程启动、等待退出 / 停止
gpu.rs        Linux PRIME 环境变量与 Windows 高性能 GPU 注册表偏好
```

## 设计意图

### 三层选项

- `LaunchChainOptions` 只控制启动链：账户来源、版本、Java 解析器、JVM 兼容性、文件完整性、
  内存偏好。
- `GameLaunchOptions` 只控制生成参数：窗口、快速游玩、客户端 ID、自定义信息、附加 JVM /
  游戏参数。
- `ProcessOptions` 只控制游戏进程：工作目录、优先级、显卡偏好与可选的日志文件路径。

`version_isolation` 不是启动参数，也不再作为布尔值向下传：配置层按它算出 `game_dir` 与
`ProcessOptions.working_dir`。`generate_arguments` 用 `game_dir` 替换 `${game_directory}`，
`spawn_game` 用 `working_dir` 作为子进程的 `current_dir`；两者互不推导。`launch_chain`
要求两者一致，参数错误会在构图时立刻暴露。

### Java 与内存

启动链只使用 `dmcl_java::JavaResolver` 与 `JavaOption`：`SelectJavaTask` 负责选 Java 并产出
`JavaOption`，`generate_arguments` 只接收已选好的 Java，不再自己解析。找不到 Java 且
`JvmCompatibility::Complete` 时才下载 JRE；`Ignore` 直接使用，`Check` 在不匹配时等用户确认。
`Complete` 内嵌 `java_installed_hook`，安装成功后交给调用方决定是否写回配置；`Ignore` /
`Check` 不需要 hook，也不会触发自动安装。

内存偏好放在 `LaunchChainOptions.memory`（`MemoryOptions`）。`GenerateArgsTask` 在拿到已选
Java 后按它的架构调用 `resolve_memory`，把确定下来的 `MemorySize` 传给
`generate_arguments`；后者只展开 `-Xms` / `-Xmx`，不做自动分配。

### 生成启动参数

`GameLauncher` 已删除，启动参数由自由函数 `generate_arguments` 生成，`GenerateArgsTask` 只是
任务适配器。它拼 classpath、主类、JVM / 游戏参数、快速游玩与窗口参数，并替换模板；需要用户
确认的警告（库版本无法比较、Xms 大于 Xmx）通过 `TaskContext` 上报。`${game_assets}` 与安装
时的资源目录保持一致：virtual 索引（如 `legacy`）指向 `assets/virtual/<id>`，pre-1.6 的
`map_to_resources` 索引指向根目录的 `resources`。

1.6 之前的版本按游戏目录查找 `resources`，因此开启版本隔离（`game_dir` 不在根目录）时，
`generate_arguments` 会先弹一条警告，说明该版本可能不支持版本隔离，由用户决定是否继续。

### 进程与快速游玩

`GameLaunchOptions.quick_play` 对应 Minecraft 1.20+ 的 `--quickPlaySingleplayer` /
`--quickPlayMultiplayer` / `--quickPlayRealms`，由 `generate_arguments` 拼进游戏参数。
`ProcessOptions.priority` 只影响起进程：Windows 用进程创建标志，Unix 用 `nice`；Unix 上负
nice 需要权限，没有权限时保持当前优先级启动。

`ProcessOptions.prefer_discrete_gpu` 控制启动时是否请求独立显卡。Linux 上给游戏进程注入
`DRI_PRIME=1`，检测到 `/proc/driver/nvidia/version` 时再追加
`__NV_PRIME_RENDER_OFFLOAD=1`、`__GLX_VENDOR_LIBRARY_NAME=nvidia`、
`__VK_LAYER_NV_optimus=NVIDIA_only`。Windows 上在起进程前把本次实际使用的 Java 可执行
文件绝对路径写入 `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`，值为
`GpuPreference=2;`；写入失败只上报警告，不阻止启动，关闭选项时不改注册表。其它平台无操作。

`ProcessOptions.log_path` 决定 stdout / stderr 的去向：`None` 继承调用方输出，`Some(path)`
把两路输出逐行写进同一个文件。`session_log_path(instance)` 在系统临时目录下生成唯一路径；
父目录与文件由 `spawn_game` 创建，创建失败时退回继承输出，`GameMonitor::log_path()` 返回
`None`。`GameMonitor::wait()` 会等读取任务读到 EOF 再返回，保证日志已经收尾。

`GameMonitor::kill()` 强制结束进程；`GameMonitor::stop(grace)` 先请求游戏正常退出：Unix /
macOS 发 `SIGTERM`，Windows 向该进程的顶层可见窗口发 `WM_CLOSE`，让 Minecraft 走关闭窗口 /
shutdown hook 的存档路径。等待 `grace` 后仍未退出（或进程还没有可关闭的窗口）再回退到强制
结束。宽限期由调用者决定；本 crate 只提供机制。

`launch_chain` 的最终节点返回 `GameSession { monitor, launch }`：除了未 wait 的
`GameMonitor`，还带着本次启动的 `PreparedLaunch` 快照，供 GUI 的异常退出报告使用。

### 启动与文件物化解耦

`generate_arguments` 只负责拼命令行，起进程由 `LaunchTask` 完成；文件完整性由
`dmcl_game::check_integrity` 负责，**是否修复交给调用者**。需要「缺了就补」的一站式流程时，
用 `launch_chain`：它先取得实例锁，再按「检查游戏完整性 → 登录 → 启动」组织任务图，文件
检查与 Java 选择可以并行，natives 同时依赖二者；登录等到文件与 natives 都完成后再进行，
避免在线会话在长时间下载中过期。整张图共享一个 `DownloadContext`。读取版本后还会校验
`.dmcl/patches.json` 历史里的依赖声明，历史无法识别或依赖有问题时通过任务警告让用户确认
是否继续启动。

`LaunchChainOptions.game_integrity` 决定这条链对文件缺失的处理：忽略直接跳过检查；仅检查
列出缺失项、等用户确认后继续，不补全；检查并补全在缺失时下载修复。只有检查并补全会下载
缺失的 natives jar，其余模式只解压本地已有的 jar；安装流程已按当前平台下载好 natives。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 版本规划、完整性检查与 natives：[crates/dmcl-game/README.md](../dmcl-game/README.md)
- Java 探测与 JRE 安装：[crates/dmcl-java/README.md](../dmcl-java/README.md)
- 任务图、Step 与事件：[crates/dmcl-task/README.md](../dmcl-task/README.md)
