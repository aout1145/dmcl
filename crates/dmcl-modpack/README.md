# dmcl-modpack

本地 Modrinth / CurseForge 整合包导入：识别并解析 `.mrpack` 与 CurseForge 整合包 zip，
校验路径与加载器版本，解析 CurseForge 文件信息，把整合包接入 `dmcl-install` 的安装任务图，
并读写整合包实例元数据 `.dmcl/modpack.json`。

在 workspace 内依赖 `dmcl-content`（CurseForge 文件与项目查询）、`dmcl-install`（安装图扩展
接口与加载器类型）、`dmcl-download`、`dmcl-game`、`dmcl-mcmeta` 与 `dmcl-task`。不读配置：
整合包路径与已配置的 `Providers`（含 CurseForge API key）都由调用方传入。

## 模块布局

```text
src/
  lib.rs            对外导出
  model.rs          统一模型：Modpack / ModpackFile / ModpackLoader / Overrides /
                    ModpackFormat，以及格式解析器共用的 ModpackManifest 中间模型
  format/
    mod.rs          各格式解析器入口
    modrinth.rs     modrinth.index.json → ModpackManifest
    curseforge.rs   manifest.json → ModpackManifest
  resolve.rs        公共解析流程：ModpackManifest → Modpack，平台文件查询与 resolve_local
  loader.rs         平台加载器名 / 版本 → LoaderKind 与安装器使用的具体版本
  paths.rs          跨平台安全的相对路径校验与查重键
  archive.rs        zip 清单读取与 overrides 安全提取
  metadata.rs       .dmcl/modpack.json 读写与 is_modpack_instance
  install.rs        install_modpack_task：把整合包接入安装图
  update.rs         ensure_compatible / update_modpack_task：升级已有整合包实例
```

## 设计意图

### 统一模型与格式适配

各格式解析器只把原始清单结构映射成统一的中间模型 `ModpackManifest`：公共元数据、原始
加载器声明、清单文件（直接下载地址或 CurseForge 项目 / 文件 id）、覆盖层目录与跳过计数。
随后唯一的公共解析流程 `resolve_manifest` 完成加载器归一化与数量检查、覆盖层路径与所有
目标路径校验、大小写不敏感查重、平台文件解析，最终产出统一的 `Modpack` 模型（来源格式、
名称、Minecraft 版本、加载器、待下载文件、覆盖层归档与目录、跳过的客户端不支持文件数）。
新增格式只需写一个解析器映射到 `ModpackManifest`，复用同一套校验与安装逻辑。

`resolve_local` 负责本地归档入口：按 zip 内容识别格式并读取清单，再调用格式解析器与公共
解析流程，不创建实例目录。Modrinth 清单的文件是直接下载地址与哈希；CurseForge 清单只有
项目 / 文件 id，公共解析流程通过 `dmcl_content::Providers::versions` 批量解析，并用
`Providers::projects` 的项目类别把文件分到 `mods` / `resourcepacks` / `shaderpacks`。
整合包本身的项目图标通过 `Providers::modpack_icon` 获取（Modrinth 按归档 SHA1 识别，
CurseForge 按名称搜索），拿不到时为 `None`，界面回退加载器图标。CurseForge 下载请求的
`x-api-key` 从 `Providers::download_headers` 取得并写进文件条目的请求头，不写入磁盘元数据。
以后接入 URL 或平台在线安装时，只需新增“获取归档”入口并复用同一个 `ModpackManifest` /
`Modpack` 与安装任务。

### 清单与安全校验

- 按 zip 内容识别格式（`modrinth.index.json` 优先，其次 `manifest.json`），不依赖扩展名。
- Modrinth 支持 `formatVersion: 1` 与 `game: "minecraft"`；客户端环境只跳过 `unsupported`，
  `required` / `optional` 都安装。CurseForge 的 `required` 不区分，清单列出的文件都安装。
- 拒绝 Quilt、未知加载器、多个加载器；Forge 归一化成 `<mc>-<版本>`，NeoForge 1.20.1 同样
  补 `<mc>-` 前缀。
- 文件路径统一按跨平台安全规则校验：拒绝绝对路径、`..`、反斜杠、Windows 非法字符与保留
  设备名，禁止写入 `.dmcl/`；大小写不敏感查重，防止 Windows / macOS 冲突。
- CurseForge API 对禁止第三方分发的文件可能返回空 `downloadUrl`，此时按文件 id 与文件名
  回退到 `https://edge.forgecdn.net/files/<id/1000>/<id%1000>/<文件名>`；文件不存在或仍无
  可用下载地址时，解析阶段直接报错并列出所有缺失的项目 / 文件 id，不创建实例目录。
- 覆盖层按 `overrides` → `client-overrides` 顺序提取（CurseForge 用清单里的 `overrides`
  目录名），后写覆盖先写；拒绝符号链接与越界路径。

### 安装与元数据

`install_modpack_task` 用 `dmcl_install::install_task_with` 在标准安装图里追加「安装整合包
文件」步骤：下载文件依赖 `validated`，写入覆盖层、元数据与平台图标（`logo.png`）依赖下载
任务，共享安装图的 `DownloadContext`、实例锁、进度与失败回滚。任务都只写
`versions/<name>/` 内。

安装成功后写入 `<root>/versions/<name>/.dmcl/modpack.json`（`MODPACK_METADATA_FORMAT = 1`）：
来源格式、名称 / 版本 / 作者、Minecraft 版本、加载器与文件列表（相对路径、大小、哈希、
CurseForge 项目 / 文件 id），以及可选的在线来源 `ModpackOrigin`（项目 id、版本 id、项目页
链接与项目图标地址；本地导入没有，旧元数据缺省按无来源读取）。`is_modpack_instance(root, name)` 只判断
该文件是否存在；`dmcl-config` 据此把整合包实例的 `launch.version_isolation` 强制为 `true`。

### 升级已有实例

`ensure_compatible` 只要求 Minecraft 版本与加载器类型一致，加载器版本可以变化。
`update_modpack_task` 复用 `dmcl_install::update_loaders_task_with` 的加载器更新图：按新
整合包声明更新加载器（版本变化时重装加载器 patch，相同则复用，其余补丁保持原顺序），并
与加载器安装并行执行整合包步骤——下载新清单文件覆盖同名文件、删除旧清单里有而新清单没有
的文件、提取新覆盖层、写入新图标（有则写）与新元数据。元数据记录清单文件与覆盖层文件的
SHA1；升级时旧清单中不再存在、但内容已被用户修改的文件保留，覆盖层同名文件只有在目标
不存在或内容与上次记录一致时才覆盖，因此用户添加或修改的文件都会保留。升级前会备份
将被覆盖或删除的文件，任务失败或被取消时按逆序回滚恢复；成功或回滚结束后删除临时备份。
追加步骤失败时不会写回新版本 JSON 与补丁历史。

`Modpack::install_spec` 构造基础 `InstallSpec`（Minecraft 版本与加载器），不追加默认内置
补丁；`suggested_name` 在整合包名称不合法时回退到 Minecraft 版本加加载器的默认命名。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
- 安装图扩展：[crates/dmcl-install/README.md](../dmcl-install/README.md)
- 内容提供方：[crates/dmcl-content/README.md](../dmcl-content/README.md)
