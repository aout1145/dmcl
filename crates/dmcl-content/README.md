# dmcl-content

本地内容扫描、在线内容提供方（Modrinth 与 CurseForge）与已装内容识别。负责把游戏目录里的
内容文件解析成展示信息，并按哈希在线反查版本；不读配置文件。

`game_dir` 和内容提供方都由调用方传入；本地元数据只用于展示。

## 模块布局

```text
src/
  model.rs        跨源类型：ProviderId / ContentType / ProjectRef / ProjectVersion / Relation
  provider/
    mod.rs        Provider trait、Providers（有序注册、跨源搜索 / 识别）、查询类型
    curseforge.rs CurseForge API、Murmur2 指纹、classId / modLoaderType 映射
    modrinth.rs   Modrinth API、wire 类型转换、版本级依赖归一
  local/
    mod.rs        LocalContent / LocalEntry、按 ContentType 分发、共享的并行与 zip 读取
    mods/         mods/ 扫描、并行解析、sha1、各加载器元数据
    packs/        resourcepacks/ 与 shaderpacks/ 扫描，zip 或目录
  contents.rs     已装内容：单类扫描与多平台识别
```

## 约定

- **身份是「提供方 + 平台项目 id」**：`ProjectRef { provider, id }`。每个项目按它自己的
  提供方查询版本，不做跨平台 id 映射。
- 平台差异只出现在 `provider/` 的实现里；对外统一用 `model.rs` 的类型。平台项目页链接、
  内容类型映射、分页和排序都由实现自己处理。
- CurseForge 需要 API key：编译时读 `DMCL_CURSEFORGE_API_KEY`，未设置时仍可编译，但调用方
  不应把 CurseForge 注册进 `Providers`。识别用 Murmur2 指纹（去掉空白字节、seed 1，按 u32
  的小写十六进制与平台交换）。
- 本地解析只读展示字段（名字、版本、描述、图标、加载器），不解析依赖、冲突、作者或
  许可证。加载器统一用 `Loader` 枚举；各平台在实现里把自己的 id 映射进来。没有 Forge 系
  元数据的 jar，如果注册了 FML 服务（`ITransformationService` / `IModLocator` /
  `IDependencyLocator`）或带 `TweakClass` / `FMLCorePlugin` 清单标记，也按 Forge 识别，
  显示名取文件名、不设 modId。OptiFine 单独处理：按 jar 内容识别，名称固定 `OptiFine`，
  版本取 `Config.class` 常量池里的 `OptiFine_<版本>`，图标用内置 logo，modId 记为
  `optifine`，不采信 `mods.toml` 里固定的 `1.0.0`；只有注册了 FML 服务、或 1.12 及更早
  的 coremod 标记才标成 Forge，不支持 Forge 的版本（如 1.13.2）只显示名称、版本和图标。
- 一个 jar 可以有多份元数据（multi-loader）；打不开或解析失败的 jar 也会返回，元数据为空。
  文件较多时在阻塞线程池内按文件分片并行解析，返回顺序与文件名排序一致。
- 扫描时计算 SHA1；在线反查由 `Providers::identify` 接收路径和扫描时算好的 SHA1，SHA1
  直接复用，CurseForge 的 Murmur2 才现读文件（同一种哈希只算一次），再按注册顺序保留所有
  平台的命中。识别结果只带项目归属和版本号（`IdentifiedVersion`），不解析依赖、发布时间和
  文件列表；展示再按平台各取所需，不丢掉其它平台的结果。
- 依赖关系映射成 `Relation { project, version, kind }`：`Required` / `Optional` /
  `Incompatible` / `Bundled` 原样保留，具体怎么用由调用方决定；安装流程只自动处理
  `Required` 并跳过 `Bundled`。Modrinth 的版本级依赖在解析版本时用 `/v2/versions?ids=`
  批量补出项目 id。
- 两个平台的版本列表都在本地按发布时间从新到旧排序，不依赖 API 返回顺序。
- 资源包和光影可以是 zip 或未打包目录：名称取文件 / 目录名（去掉 `.disabled` 和 `.zip`），
  图标取根目录的 `pack.png`，资源包再读 `pack.mcmeta` 的描述（文本组件摊平成纯文本，去掉旧版
  格式码）；光影没有统一元数据，只显示名称和图标。目录包没有单文件 SHA1，不做在线识别。
- `.disabled` 文件照常扫描和识别，`LocalContent::disabled()` 供界面标记停用状态。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
