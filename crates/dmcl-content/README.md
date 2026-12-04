# dmcl-content

扫描并解析 Minecraft 游戏目录里的内容。目前只实现模组。

这个 crate 是叶子 crate：不读配置文件，`game_dir` 由调用方传入。它只读内容目录，不写盘，
也不负责下载、安装或启动。

## 模块布局

```text
mods/
  meta.rs      ModMeta / ModKind / ModDependency / ModConflict / Environment
  scan.rs      async scan(&Path)：枚举 <game_dir>/mods/，分片并行解析
  parse/
    mod.rs     打开一次 jar，调度各格式，解析图标；共用的 serde 辅助类型
    fabric.rs  fabric.mod.json
    quilt.rs   quilt.mod.json
    forge.rs   META-INF/mods.toml、mcmod.info 的解析与合并
    neoforge.rs META-INF/neoforge.mods.toml
    xforge.rs  Forge / NeoForge 共用的 mods.toml 结构与转换
    icon.rs    图标路径校验、回退顺序与读取上限
```

## 约定

- 只扫描 `mods/` 顶层的 `*.jar` 和 `*.jar.disabled`；停用靠 `.disabled` 后缀，和 Prism /
  Modrinth App / HMCL 等启动器一致。
- 一个 jar 可以有多份元数据（multi-loader），`scan` 返回 `(path, Vec<ModMeta>)`。
- 打不开或解析失败的 jar 也会返回，元数据为空，方便界面列出并删除。
- 文件较多时在阻塞线程池内按文件分片并行解析，返回顺序与文件名排序一致。
- 依赖和冲突的版本范围保留原始字符串，不做求值。
- 旧版 Forge 的 `mcmod.info` 合并进同一份 Forge 元数据：`mods.toml` 优先，`mcmod.info`
  只补空字段。`mods.toml` 的依赖里出现 `neoforge` 时按 NeoForge 处理，对应 1.20.2–1.20.4；
  1.20.1 的 Forge 与 NeoForge 共用 `mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分。
- 图标先按元数据声明的路径读取；读不到时依次尝试 `icon.png`、`logo.png`、
  `assets/<id>/{icon,logo}.png`、`assets/<id>/textures/{icon,logo}.png`、`pack.png`、
  `META-INF/{icon,logo}.png` 等常见位置，超过 2 MiB 跳过。声明的路径先按原样查找，
  再试 `assets/<路径>`，兼容旧版 Forge 省略 `assets/` 的写法。Forge / NeoForge 还接受
  `[[mods]]` 外的文件级 `logoFile` 和 `[modproperties.<id>]` 里的 `catalogueImageIcon`。
- 元数据里的字符串 / 字符串数组、依赖表这类动态结构都建模成带 `serde` 的类型，
  不使用无类型的 `Value`。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
