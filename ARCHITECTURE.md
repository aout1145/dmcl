# 架构设计

本文讲 workspace 的总体结构：有哪些 crate、彼此如何依赖、共同遵守的边界，以及文档入口；
构建、打包与测试流程见文末。各 crate 的文件布局与设计意图在对应目录的 `README.md` 里；
使用方式见 [README.md](README.md)。

## 概览

一个 cargo workspace，按职责拆成二十个 crate：**文件摘要与有界缓存**（`dmcl-cache`）、**通用任务**
（`dmcl-task`）、**镜像与取数**（`dmcl-mirror`）、**Minecraft 元数据**（`dmcl-mcmeta`）、
**版本 patch**（`dmcl-mcpatch`）、**下载**（`dmcl-download`）、**版本文件物化**
（`dmcl-game`）、**Java 运行时**（`dmcl-java`）、**安装**（`dmcl-install`）、
**账户**（`dmcl-account`）、**启动**（`dmcl-launch`）、**崩溃分析**
（`dmcl-crash-analysis`）、**内容管理**（`dmcl-content`）、**整合包**（`dmcl-modpack`）、
**文件监听**（`dmcl-watch`），以及**配置**（`dmcl-config`）、**命令行前端**（`dmcl-cli`）、
**GTK4 前端**（`dmcl-gtk4`）与**应用入口**（`dmcl`）。

```text
dmcl-rs/
├── Cargo.toml                 # 纯 workspace（members + 统一的依赖版本）
└── crates/
    ├── dmcl-cache/            # 进程内缓存：有界 LRU 与文件摘要
    ├── dmcl-task/             # 通用任务 DAG + Step / 进度事件（与 MC 无关）
    ├── dmcl-mirror/           # 镜像策略、base 分组、带重试的取数
    ├── dmcl-mcmeta/           # MC 元数据文档、下载根 / 镜像覆盖、本地目录布局
    ├── dmcl-mcpatch/          # Dacite 的版本 patch 与 patch 历史
    ├── dmcl-download/         # 并发 / 分块下载（实现 dmcl-task 的 Task）
    ├── dmcl-game/             # 版本引用、实例锁、文件规划 / 完整性 / 补全、natives
    ├── dmcl-java/             # Java 探测 / 扫描 / 选择、Mojang JRE 安装
    ├── dmcl-install/          # 原版 + Fabric/Forge/NeoForge/OptiFine 安装、内置补丁
    ├── dmcl-lwjgl2-ime-fix/   # 中文输入补丁的统一 installer jar 资源（构建时嵌入）
    ├── dmcl-account/          # 账户快照、离线账户、微软登录
    ├── dmcl-launch/           # Java 选择、命令行生成、启动
    ├── dmcl-crash-analysis/   # 从游戏日志分析异常退出的可能原因
    ├── dmcl-content/          # 内容扫描、在线提供方、已装识别、依赖解析与升级检查
    ├── dmcl-modpack/          # 本地 Modrinth / CurseForge 整合包解析、元数据与安装
    ├── dmcl-watch/            # 文件监听封装：文件目标转父目录监听、防抖与目录对齐
    ├── dmcl-config/           # 配置文档、恢复与到各业务 crate Options 的转换
    ├── dmcl-cli/              # 命令行前端：命令定义、本地化与分发
    ├── dmcl-gtk4/             # GTK4/libadwaita 前端（由自身 gtk4 feature 门控）
    └── dmcl/                  # 应用入口：单实例锁、前端分派与 dacite 二进制
```

## 依赖关系

按 crate 看（箭头表示「依赖」）：

```text
dmcl-cache
dmcl-task
dmcl-watch
dmcl-mirror
dmcl-mcmeta ─────► dmcl-mirror
dmcl-mcpatch ────► dmcl-mcmeta / dmcl-mirror
dmcl-download ───► dmcl-mirror / dmcl-task / dmcl-cache

dmcl-game ──────► dmcl-mcmeta / dmcl-mcpatch / dmcl-mirror / dmcl-download / dmcl-task
dmcl-java ──────► dmcl-mcmeta / dmcl-mirror / dmcl-download / dmcl-task
dmcl-account ───► 无业务 crate 依赖
dmcl-lwjgl2-ime-fix ──► 无业务 crate 依赖

dmcl-install ───► dmcl-game / dmcl-java / dmcl-mcmeta / dmcl-mcpatch / dmcl-mirror / dmcl-download / dmcl-task
                  / dmcl-lwjgl2-ime-fix
dmcl-launch ────► dmcl-account / dmcl-game / dmcl-java / dmcl-mcmeta / dmcl-mcpatch / dmcl-task
dmcl-crash-analysis ──► 无业务 crate 依赖
dmcl-content ─────────► dmcl-mirror / dmcl-cache
dmcl-modpack ─────────► dmcl-content / dmcl-download / dmcl-game / dmcl-install
                        / dmcl-mcmeta / dmcl-task

dmcl-config ─────► dmcl-cache / dmcl-account / dmcl-download / dmcl-game / dmcl-install
                  / dmcl-java / dmcl-launch / dmcl-mcmeta / dmcl-mirror / dmcl-modpack
dmcl-cli ────────► dmcl-config / dmcl-account / dmcl-content / dmcl-game / dmcl-install
                  / dmcl-java / dmcl-launch / dmcl-mcmeta / dmcl-mirror / dmcl-modpack
                  / dmcl-task
dmcl-gtk4 ───────► dmcl-config + 各业务 crate（整个 crate 由 gtk4 feature 门控）
dmcl ───────────► dmcl-config / dmcl-cli / dmcl-task；开启 gtk4 feature 时依赖 dmcl-gtk4
```

- `dmcl-cache` 是最底层的缓存设施（有界 LRU 与文件摘要缓存），不依赖任何业务 crate；
- `dmcl-task`、`dmcl-watch` 与 `dmcl-mirror` 互不依赖；`dmcl-mirror` 自己拥有进程级 HTTP 响应
  缓存（仅 GET / HEAD，按 `Cache-Control` / `Expires` / `ETag` 等 HTTP 缓存语义判定），内容
  提供方与 MC 元数据等所有取数共用；
- `dmcl-mcmeta` 只依赖 `dmcl-mirror`，负责 MC 的下载根 / 镜像覆盖关系与文档；
- `dmcl-mcpatch` 依赖 `dmcl-mcmeta` / `dmcl-mirror`，负责 Dacite 自己的加载器 patch、
  补丁依赖声明与校验、`.dmcl/patches.json` 安装历史与版本 JSON 读取；它不做安装，也不认识配置；
- `dmcl-download` 依赖 `dmcl-mirror`（重试 / 限流辅助）、`dmcl-task` 与 `dmcl-cache`（本地
  校验复用文件摘要缓存）；
- `dmcl-game` 负责「一个版本在磁盘上是什么、该有哪些文件、缺了什么、怎么补齐」；
- `dmcl-java` 负责 Java 探测 / 选择与 JRE 安装，不认识游戏文件；
- `dmcl-lwjgl2-ime-fix` 只有资源：整体嵌入的上游 unified installer jar，不理解其中的
  清单、模板或生成逻辑；
- `dmcl-account` 负责账户快照、离线账户与微软登录，不认识启动链、任务系统或配置文件；
- `dmcl-crash-analysis` 只做日志文本分析，不读文件、不认识启动链，调用方把日志拼好传进来；
- `dmcl-content` 负责本地内容扫描、在线内容提供方、已装内容识别、依赖解析与升级检查；内容目录和提供方由调用方传入，不读配置、不写盘；文件摘要复用 `dmcl-cache`，HTTP 响应复用 `dmcl-mirror` 的进程级缓存；
- `dmcl-modpack` 负责本地 Modrinth / CurseForge 整合包的清单解析、路径与加载器校验、覆盖层
  提取、整合包元数据与接入安装图的安装任务；通过 `dmcl-install` 的构图扩展接口追加自定义
  步骤，依赖 `dmcl-content` 批量查询 CurseForge 文件与项目；
- `dmcl-watch` 负责跨平台文件监听：把文件目标转换为父目录监听、缺失路径退回最近存在的祖先目录、目录变化后自动对齐监听集合、防抖并过滤事件；不依赖任何业务 crate 或 GUI；
- `dmcl-install` 与 `dmcl-launch` 是**平级能力**：都通过 `dmcl-game` 使用同一套规划 /
  完整性 / natives，通过 `dmcl-java` 使用同一套 Java 解析；`dmcl-launch` **不依赖**
  `dmcl-install`，只通过 `dmcl-account` 取用账户；
- `dmcl-config` 是唯一知道配置文件存在的 crate：读配置、恢复配置，并把配置翻译成各业务
  crate 的 `*Options`（因此依赖 `dmcl-game` / `dmcl-install` / `dmcl-java` / `dmcl-launch`
  等业务 crate，负责转换而不是业务）；
- `dmcl-cli` 与 `dmcl-gtk4` 是平级的两个前端：都从调用方拿到 `Config` / `LoadedConfig`，
  把预览与任务交给业务 crate，彼此不依赖；
- `dmcl` 只做应用入口：进程级单实例、配置同步加载、前端分派与 `dacite` 二进制；
  `dmcl-gtk4` 的唤醒回调由入口通过注册参数接入，避免反向依赖；
- `dmcl-gtk4` 的全部内容由自身 `gtk4` feature 门控，`dmcl` 的 `gtk4` feature 同时启用它；
  `dmcl` 的 `full` feature 聚合全部可选功能（目前即 `gtk4`），开发与完整验证统一使用它；
  默认 workspace 构建不编译 GTK 代码，也不要求 GTK 开发库。

不引入反向 / 环形依赖；也不要为了「两个 crate 都要用」随手新建 common crate —— 就近拆分，
或各留一份小副本。

## crate 不读配置

除 `dmcl-config` 外，**没有任何 crate 会去读配置文件**。所有外部输入都由调用者通过结构体传入：

| crate           | 入参                                                                                  |
| --------------- | ------------------------------------------------------------------------------------- |
| `dmcl-cache`    | 文件摘要单例由应用入口按配置启停；通用缓存容器由使用方自行构造；不涉及 HTTP 响应        |
| `dmcl-task`     | 无（纯任务抽象）                                                                      |
| `dmcl-mirror`   | `FetchOptions`（UA、重试、退避、超时）、调用方构造的 `MirrorSet`；HTTP 缓存由应用入口按配置启停 |
| `dmcl-mcmeta`   | `MirrorSet`（MC 根表）、`MirrorPolicy`；取数入口是 `McMetaSource` trait                 |
| `dmcl-mcpatch`  | 无（纯文档与路径操作）                                                                |
| `dmcl-download` | `DownloadOptions`（并发、分块、重试、UA 等）、`DownloadItem`（地址、校验、附加请求头） |
| `dmcl-game`     | `GameFilesOptions`（下载源、下载策略、是否跳过音乐）                                  |
| `dmcl-java`     | `JavaResolver`（选 Java）、`JavaRuntimeOptions` + `JreInstallRequest`（装 JRE）       |
| `dmcl-lwjgl2-ime-fix` | 无（构建时按固定 release 取 installer jar）                                  |
| `dmcl-install`  | `InstallOptions`（根目录、游戏文件选项、Java 解析器、JRE 安装位置）                   |
| `dmcl-account`  | `RefreshTokenStore`（凭据存取）、`DeviceCodePresenter`（登录提示展示）                |
| `dmcl-launch`   | `LaunchChainOptions`（账户登录源、`VersionRef`、`JavaResolver`、JVM 兼容性、文件完整性、内存偏好）、`GameLaunchOptions`、`ProcessOptions`、`GameFilesOptions` |
| `dmcl-crash-analysis` | 日志文本、`Exit`（退出码 / 信号）                                                 |
| `dmcl-content`  | 内容目录、`Providers`、`ProviderId` / `ProjectRef`、`ChangeContext` / `UpgradeContext`、已选版本与可选依赖、实例游戏版本与加载器（升级检查） |
| `dmcl-modpack`  | 整合包文件路径、`Providers`、`InstallOptions` 与 `InstallSpec` |
| `dmcl-watch`    | 监听目标与 `WatchSpec`（关注的文件 / 目录、事件过滤、静默期）                         |
| `dmcl-cli`      | `Config` / `LaunchConfig`、根目录与命令参数                                           |
| `dmcl-gtk4`     | `LoadedConfig`、`Gtk4Renderer`、唤醒回调注册；通过 `dmcl-config` 读写配置              |
| `dmcl`          | 无业务输入；只调用 `dmcl-config` 同步加载配置后分派前端                               |

`dmcl-config` 是唯一读写配置文件的 crate。这样每个业务 crate 都能被 GUI / TUI / 测试用
自定义选项直接调用。

## crate 文档

各 crate 的 README 说明它的职责、依赖、文件布局和设计意图：

| crate | 一句话职责 | 文档 |
| --- | --- | --- |
| `dmcl-cache` | 进程内缓存：有界 LRU 与文件摘要 | [crates/dmcl-cache/README.md](crates/dmcl-cache/README.md) |
| `dmcl-task` | 通用任务 DAG、Step / 全局进度、取消与回滚 | [crates/dmcl-task/README.md](crates/dmcl-task/README.md) |
| `dmcl-mirror` | 镜像策略、base 分组、带重试的取数 | [crates/dmcl-mirror/README.md](crates/dmcl-mirror/README.md) |
| `dmcl-mcmeta` | 强类型元数据文档、下载根与镜像覆盖、目录布局 | [crates/dmcl-mcmeta/README.md](crates/dmcl-mcmeta/README.md) |
| `dmcl-mcpatch` | 加载器 patch、patch 历史与版本文档读写 | [crates/dmcl-mcpatch/README.md](crates/dmcl-mcpatch/README.md) |
| `dmcl-download` | 多文件并发 + 大文件分块的下载任务 | [crates/dmcl-download/README.md](crates/dmcl-download/README.md) |
| `dmcl-game` | 版本引用、文件规划 / 完整性 / 补全、natives | [crates/dmcl-game/README.md](crates/dmcl-game/README.md) |
| `dmcl-java` | Java 探测 / 扫描 / 选择、Mojang JRE 安装 | [crates/dmcl-java/README.md](crates/dmcl-java/README.md) |
| `dmcl-lwjgl2-ime-fix` | 中文输入补丁的统一 installer jar | [crates/dmcl-lwjgl2-ime-fix/README.md](crates/dmcl-lwjgl2-ime-fix/README.md) |
| `dmcl-install` | 原版元数据、加载器 / OptiFine 安装、版本目录原子性 | [crates/dmcl-install/README.md](crates/dmcl-install/README.md) |
| `dmcl-account` | 账户快照、离线账户、微软设备代码登录与静默刷新 | [crates/dmcl-account/README.md](crates/dmcl-account/README.md) |
| `dmcl-launch` | Java 选择、命令行生成、启动与监控 | [crates/dmcl-launch/README.md](crates/dmcl-launch/README.md) |
| `dmcl-crash-analysis` | 从游戏日志判断崩溃原因，给出结论与建议 | [crates/dmcl-crash-analysis/README.md](crates/dmcl-crash-analysis/README.md) |
| `dmcl-content` | 本地内容扫描、在线提供方、已装识别、依赖解析与升级检查 | [crates/dmcl-content/README.md](crates/dmcl-content/README.md) |
| `dmcl-modpack` | 本地整合包解析、覆盖层提取、元数据与安装 | [crates/dmcl-modpack/README.md](crates/dmcl-modpack/README.md) |
| `dmcl-watch` | 跨平台文件监听：文件目标转父目录监听、防抖与目录集合对齐 | [crates/dmcl-watch/README.md](crates/dmcl-watch/README.md) |
| `dmcl-config` | 配置文档、恢复与到各业务 Options 的转换 | [crates/dmcl-config/README.md](crates/dmcl-config/README.md) |
| `dmcl-cli` | 命令行前端：命令定义、本地化与分发 | [crates/dmcl-cli/README.md](crates/dmcl-cli/README.md) |
| `dmcl-gtk4` | GTK4/libadwaita 图形前端 | [crates/dmcl-gtk4/README.md](crates/dmcl-gtk4/README.md) |
| `dmcl` | 应用入口：单实例锁、前端分派与 `dacite` 二进制 | [crates/dmcl/README.md](crates/dmcl/README.md) |

GTK4 前端文档按目录拆分，入口是
[crates/dmcl-gtk4/README.md](crates/dmcl-gtk4/README.md)（整体架构与
relm4 约定）。

新增或调整设计时，细节写进对应 crate 的 README；只有跨 crate 的总体结构 / 依赖变化才改
本文件。

## 构建

需要 stable Rust **1.96** 或更新。图形界面由 `dmcl` 的 cargo feature `gtk4` 门控，该 feature
启用 `dmcl-gtk4/gtk4`（`dmcl-gtk4` 整个 crate 也由同名 feature 门控），默认不编译；只构建
命令行用 `cargo build --release`。`dmcl` 的 `full` feature 聚合全部可选功能，开发与完整构建
统一用 `--features full`；图形界面需要 GTK ≥ 4.22 与 libadwaita ≥ 1.9。

依赖安装：

- **Debian / Ubuntu**：`sudo apt install libgtk-4-dev libadwaita-1-dev`
- **macOS**：`brew install pkgconf gtk4 libadwaita`
- **Windows**：用 MSYS2 CLANG64 安装 `mingw-w64-clang-x86_64-clang`、
  `mingw-w64-clang-x86_64-pkgconf`、`mingw-w64-clang-x86_64-gtk4` 与
  `mingw-w64-clang-x86_64-libadwaita`，再用 `stable-x86_64-pc-windows-gnullvm` 工具链
  构建。`windows-gnu` 默认链接 MSVCRT，只有 `gnullvm` 使用 UCRT。带 `gtk4` 的构建是窗口
  子系统，双击不会多出控制台窗口，但从终端运行也看不到输出；需要命令行就用默认构建。

微软登录需要在编译时传入 Azure 公共客户端应用的 client id：

```bash
DMCL_MICROSOFT_CLIENT_ID=<client-id> cargo build --release --features full
```

不设置也能编译，只是登录 Microsoft 账户时会提示缺少应用 ID；离线账户不受影响。

设置 `DMCL_OS_MANAGED_UPDATES=1` 编译时禁用启动器内置的更新检查，界面显示「更新由操作系统
管理」；适合由包管理器分发更新的包（`packaging/aur` 已启用）。未设置或为其他值时保持内置
更新检查。

`dmcl-lwjgl2-ime-fix` 的 build script 会从 lwjgl2-ime-fix 的 release（tag 为 `v` + 该 crate
自己的版本，不跟 workspace）取回统一 installer jar 并整体嵌入二进制；首次构建需要联网，之后
由 `OUT_DIR` 缓存。离线构建时把 `DMCL_LWJGL2_IME_FIX_DIR` 指向含该 installer jar 的目录。

## 打包与发布

版本号按发布递增：当前仓库的版本号就是下一次发布的版本号（`0.0.1`、`0.0.2`……直到
`1.0.0`），打 `v<version>` tag 发版后，再把仓库版本号加一，不提前/滞后于已发布的 tag。
每次修改版本时同时更新根 `Cargo.toml` 的 `[workspace.package] version` 和
`[workspace.dependencies]` 里所有 `dmcl-*` 的 `version`（`dmcl-lwjgl2-ime-fix` 的版本独立，
跟随上游补丁，不跟 workspace）。

CI 入口是 `.github/workflows/build.yaml`：preflight 先校验 `Cargo.lock`、根版本与 workspace
依赖版本一致，`v<version>` tag 与根 `Cargo.toml` 的 `version` 一致且位于 `main`，发布构建
（push `main` 或 `v*` tag）要求仓库 secret `DMCL_MICROSOFT_CLIENT_ID` 非空；随后并行跑
Linux / Windows / macOS 的默认构建与 GTK4 构建（`build-gtk4.yaml`）、依赖漏洞审计
（`audit.yaml`，每周也独立跑一次）。正式版（`v*` tag）要求全部通过后才进入发布 job；
nightly 在 preflight 通过后，即使审计或部分平台构建失败也发布成功平台的产物，所有平台
都没有产物时不发布。所有构建都使用 `--locked`。GTK4 构建会读取 `DMCL_MICROSOFT_CLIENT_ID`，
并在配置了 `DMCL_CURSEFORGE_API_KEY` 时一并注入，产出带运行时的包：Linux 是
`Dacite-<version>-linux-<arch>.AppImage`，Windows 是
`Dacite-<version>-windows-<arch>.zip` 与 Inno Setup 安装包
`Dacite-<version>-windows-<arch>-setup.exe`，macOS 是 `Dacite-<version>-macos-<arch>.zip`。
这里的 `<version>` 是该次构建的显示版本：稳定版构建是纯版本号，nightly 构建是
`<version>-nightly+<提交时间戳>`。

推送到 `main` 时删除并重建 `nightly` prerelease，让它按发布时间排在 Release 列表顶部；
nightly 的资产文件名和发布说明里的版本都使用 nightly 格式的显示版本，发布说明还会列出
缺失的平台（全部齐全时写「无」）。推送 `v<version>`
tag 时发布标题为 `v<version>` 的 Release，说明由 GitHub 自动生成。Release 只分发上述
GTK4 包，命令行版本从源码用默认构建编译。GTK4 构建时 CI 设置 `DMCL_BUILD_CHANNEL`
（`v*` tag 为 `stable`，其余默认 `nightly`），`dmcl-config/build.rs` 自动从 git 获取提交
时间（可用 `DMCL_COMMIT_TIME` / `SOURCE_DATE_EPOCH` 覆盖），生成显示用版本号
`<version>-nightly+<提交时间戳>`；两个更新渠道都用完整显示版本做版本号比较。

## 开发与测试

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo clippy --workspace --all-targets --features full -- -D warnings
cargo test --workspace --features full
```

需要联网的测试标了 `#[ignore]`，用 `cargo test --workspace -- --ignored` 单独运行。
