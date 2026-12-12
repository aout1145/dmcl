# dmcl-content

本地内容扫描、在线内容提供方（目前 Modrinth）与同源依赖求解。负责算出「要装什么、
删什么」，不下载文件，也不读配置文件。

`game_dir`、依赖清单和内容提供方都由调用方传入；本地元数据只用于展示，依赖和冲突一律
取自在线版本。

## 模块布局

```text
src/
  model.rs        跨源类型：ProviderId / ContentType / ProjectRef / ProjectVersion / Relation
  provider/
    mod.rs        Provider trait、Providers、SearchQuery / VersionFilter
    modrinth.rs   Modrinth API、wire 类型转换、版本级依赖归一
  local/
    mod.rs        LocalContent / LocalEntry、按 ContentType 分发、共享的并行与 zip 读取
    mods/         mods/ 扫描、并行解析、sha1、各加载器元数据
    packs/        resourcepacks/ 与 shaderpacks/ 扫描，zip 或目录
  manifest.rs     依赖哈希清单（只定义结构，不做文件 IO）
  installed.rs    目录聚合 + 在线识别 + 依赖/用户分类
  resolve.rs      同源贪心依赖求解
  plan.rs         文件级操作计划
  manager.rs      门面：search / installed / resolve / plan
```

## 约定

- **身份是「提供方 + 平台项目 id」**：`ProjectRef { provider, id }`，不假设不同平台之间
  有可靠对应；求解只在同一个提供方内进行。
- 平台差异只出现在 `provider/` 的实现里；对外统一用 `model.rs` 的类型。平台项目页链接、
  内容类型映射、分页和排序都由实现自己处理。
- 本地解析只读展示字段（名字、版本、描述、图标、加载器格式），不解析依赖、冲突、作者或
  许可证。加载器格式用本地枚举 `ModLoader` 表示；平台加载器 id 属于在线侧。没有 Forge 系
  元数据的 jar，如果注册了 FML 服务（`ITransformationService` / `IModLocator` /
  `IDependencyLocator`）或带 `TweakClass` / `FMLCorePlugin` 清单标记，也按 Forge 识别，
  显示名取文件名、不设 modId。OptiFine 单独处理：按 jar 内容识别，名称固定 `OptiFine`，
  版本取 `Config.class` 常量池里的 `OptiFine_<版本>`，图标用内置 logo，modId 记为
  `optifine`，不采信 `mods.toml` 里固定的 `1.0.0`；只有注册了 FML 服务、或 1.12 及更早
  的 coremod 标记才标成 Forge，不支持 Forge 的版本（如 1.13.2）只显示名称、版本和图标。
- 一个 jar 可以有多份元数据（multi-loader）；打不开或解析失败的 jar 也会返回，元数据为空。
  文件较多时在阻塞线程池内按文件分片并行解析，返回顺序与文件名排序一致。
- 扫描时计算 SHA1：既用于清单归属判断，也用于 Modrinth 反查。识别按 `Providers` 的顺序
  取第一个认出来的源，不做合并，也不据此做依赖解析。
- 依赖关系映射成 `Relation { project, version, kind }`：`Required` 递归求解，`Optional` 只进
  建议，`Incompatible` 和已装/已选项目比对，`Bundled` 不单独安装。Modrinth 的版本级依赖
  在解析版本时用 `/v2/versions?ids=` 批量补出项目 id。
- 求解是贪心的：取最新兼容版本、支持钉具体版本、深度上限 20、失败跳过、不做回溯；不同分支
  要求同一项目的不同版本时记警告，不静默替换。
- 计划按内容哈希计算，不比较版本号：闭包里的文件不在磁盘上就新增，清单里的文件不再被闭包
  引用就删除；只有求解覆盖了全部已装根（没有未识别的用户文件）时才自动删除，否则交给用户
  确认。目标文件名冲突时加哈希后缀，绝不覆盖已有文件。
- 依赖清单只记 dmcl 作为依赖安装的文件 SHA1；每类内容各有一份清单，求解、计划和页面分组
  只用同一类型的那份，避免跨类型误删。清单命中的文件可以自动升级 / 清理，其余文件视为
  用户文件，永不自动删除。清单不做文件 IO。
- 资源包和光影可以是 zip 或未打包目录：名称取文件 / 目录名（去掉 `.disabled` 和 `.zip`），
  图标取根目录的 `pack.png`，资源包再读 `pack.mcmeta` 的描述（文本组件摊平成纯文本，去掉旧版
  格式码）；光影没有统一元数据，只显示名称和图标。目录包没有单文件 SHA1，不做清单归属和
  在线识别。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
