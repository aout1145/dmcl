# dmcl-config

`crates/dmcl-config` —— 应用层**唯一**读取配置文件的 crate。它把 `dmcl.json` 与实例覆盖
读成 `Config` / `LaunchConfig`，并翻译成各业务 crate 需要的 `*Options`。除它之外没有任何
crate 会去读配置文件，业务 crate 因此可以被 GUI / TUI / 测试用自定义选项直接调用。

## 文件布局

```text
lib.rs            对外导出与格式版本
build.rs          生成界面 / CLI 共用的构建版本号与开关
model/
  mod.rs          Config 与跨段校验
  account.rs      accounts 数组、稳定记录 id、登录源与钥匙串
  download.rs     download 段与下载选项映射
  gtk4.rs         GTK4 前端界面偏好
  java.rs         java.installations 数组、路径规范化和 Java 选择
  launch.rs       launch 段与实例类型化覆盖层 LaunchOverrides
  launcher.rs     启动器自身设置（更新渠道与启动检查开关）
  instance.rs     实例元数据：分类与图标选择
  minecraft.rs    minecraft.roots 数组、默认标记与根目录操作
io/
  mod.rs          全局配置加载、恢复写回与保存
  recovery.rs     逐段 / 逐字段 / 逐数组条目严格解析
  file.rs         原子写、权限收紧与备份
  instance.rs     实例 dmcl.json 读取、恢复、分类与覆盖层写入
convert.rs        配置到各业务 crate Options 的转换
warning.rs        ConfigError / ConfigWarning / WarningAction
```

## 设计意图

### 唯一的配置读取层

这一层把配置翻译成各业务 crate 的 `*Options`，启动配置由 `Config::launch_options`
翻译成启动链 / 游戏参数 / 进程参数三份选项，以及生成参数用的游戏目录。

### 全局配置（`format: 2`）

全局配置包含 `format` 与 `launcher` / `minecraft` / `java` / `accounts` / `launch` /
`download` / `gtk4`。旧版本配置不做迁移：`format` 不是当前版本时整份重置为默认值，先在
同目录备份原文件，再把默认配置写回。保存时先写临时文件再改名覆盖。

解析按字段 / 数组条目严格恢复：坏字段回退默认值，数组里的坏条目丢弃，未知字段与未知段
忽略并产生警告，其余配置保留。问题、备份与写回结果汇总成 `ConfigError` 由 CLI 打印到
stderr、GUI 弹窗提示。备份失败时不覆盖原文件。警告只记录 `path + action + reason`，由
前端拼文案。

跨字段与集合约束在恢复后统一修复：

- `minecraft.roots` 为数组，条目是 `name` / `path` / `default`；名称非空且唯一，路径非空，
  恰好一个条目 `default: true`。没有有效目录时补回默认「官方启动器」目录。取用根目录时
  才把路径绝对化，读写配置不改写路径写法。
- `java.installations` 是数组，条目存规范化绝对目录路径、大版本与架构；路径重复时保留
  第一项。`launch.java` 与 `java.installer` 写 `"autoselect"` 或某个 Java 的路径，指向
  不存在的路径时回退自动选择；Java 路径编辑会把两个选择里的旧路径同步到新路径。
- `accounts` 是数组，每项保存账户记录 `id`（`account:<UUIDv7>`）与 Minecraft 档案 `uuid`
  （均必填；`id` 须为 `account:<UUID>`，`uuid` 须为合法 UUID，加载时统一规范化为小写连字符
  形式）以及玩家名；`id` 与 `uuid` 各自唯一。`launch.account` 引用账户记录 `id`。微软账户
  凭据存在系统钥匙串，按账户记录 `id` 存取；刷新 / 重新登录只更新玩家名与档案 `uuid`，
  账户记录 `id`、默认选择和实例覆盖保持不变。创建离线账户时 UUID 按玩家名由官方离线规则
  派生，加载时只校验其格式并保留配置里写的值。
- 镜像策略、并发、分块、重试、跳过音乐、CurseForge API key 与两个进程内缓存开关都在
  `download` 段；安装器 processor 的 Java 选择在 `java.installer`。

### 实例覆盖

实例配置位于 `versions/<version_name>/.dmcl/dmcl.json`，带自己的 `format`（当前为 2，
缺失时按当前版本恢复并产生警告）。`launch` 用类型化的 `LaunchOverrides` 逐字段覆盖全局
配置：缺省继承，可空字段写 `null` 表示覆盖为 `None`，合法值直接覆盖；坏字段和失效的
账户 / Java 选择都回退全局值并告警。`instance.category` 记录分类，`instance.icon` 记录
图标选择：`null` 自动、`"custom"` 使用 `logo.png`，其余为固定内置图标（`"release"`、
`"snapshot"`、`"old"`、`"forge"`、`"neoforge"`、`"fabric"`、`"optifine"`）；旧实例缺少
`instance.icon` 且存在 `logo.png` 时按 `"custom"` 处理。实例元数据统一通过
`read_instance_metadata` / `update_instance_metadata` 读取与更新。

整合包实例（存在 `versions/<version_name>/.dmcl/modpack.json`）在加载实例配置后始终强制
`launch.version_isolation = true`，忽略全局配置与实例覆盖；实例配置缺失或损坏时也同样生效。
异步读取实例配置（CLI / GUI 启动、实例设置页初始化）时先取得该实例的
`dmcl_game::InstanceLock`。发现恢复需要时先备份原文件，再写回字段级修复结果（移除坏字段、
未知字段与未知段，补齐 `format`）；JSON 语法错误、顶层不是对象、`format` 不兼容或读取
失败时写回只含当前 `format` 的默认实例配置。同步展示读取只在内存中解析恢复，不备份、
不写回；设置页打开时的异步读取负责修复。实例配置的各类异步写入与自动修复共用同一把实例
锁，与同一实例的安装 / 更新 / 启动串行化。写入已有文件前校验格式版本，无法解析、缺少
`format` 或版本不兼容时拒绝覆盖（新建文件写入当前 `format`）。

### 构建元数据

`build.rs` 在编译时生成 `DMCL_BUILD_CHANNEL`、`DMCL_DISPLAY_VERSION` 与
`DMCL_OS_MANAGED_UPDATES`，并在 crate 根导出 `DISPLAY_VERSION` / `OS_MANAGED_UPDATES` 供
CLI 与 GTK4 前端共用；`UpdateChannel` 的默认值跟随构建渠道。

`DMCL_BUILD_CHANNEL` 缺省为 nightly，只有显式设为 `stable` 才显示纯 `<version>`；nightly
显示为 `<version>-nightly+<提交时间戳>`，取不到提交时间时显示 `<version>-nightly`。提交
时间依次从 `DMCL_COMMIT_TIME`、`SOURCE_DATE_EPOCH` 或 git 仓库获取。`DMCL_OS_MANAGED_UPDATES`
只在显式设为 `1` 或 `true` 时归一化为 `1`。

### Java 缓存与选择

`java search` 与首选项里的搜索会扫描本机，按规范化路径去重后把目录、大版本与架构合并进
`java.installations`；之后启动只读这份缓存。`java.installations` 里存的是 java / javaw
可执行文件所在的规范化绝对目录，执行时再拼上 `JAVA_EXECUTABLE`（Windows 上是
`javaw.exe`）。搜索时 GUI 会探测现有条目并直接删除无法执行或版本不可用的，CLI 需要
`--prune` 才删除，`--dry-run` 只打印将要新增与移除的条目。CLI 启动只认配置，不会扫描或
下载；GUI 没有可用条目或没有匹配版本时会先扫描本机，仍没有则下载 Mojang JRE 并写回配置。
安装器 processor 使用的 Java 由 `java.installer` 决定，与启动 Java 分开。
