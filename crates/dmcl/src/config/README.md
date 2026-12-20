# config

`crates/dmcl/src/config` —— 应用层**唯一**读取配置文件的模块。它把 `dmcl.json` 与实例覆盖
读成 `Config` / `LaunchConfig`，并翻译成各业务 crate 需要的 `*Options`。除 `dmcl` 外没有
任何 crate 会去读配置文件，业务 crate 因此可以被 GUI / TUI / 测试用自定义选项直接调用。

## 文件布局

```text
mod.rs          整份文档读写、格式版本、恢复备份与跨段编排
account.rs      账户配置段
download.rs     下载配置段与下载 Options 转换
gtk4.rs         GTK4 前端界面偏好
instance.rs     实例 dmcl.json 的 instance 段（分类）与实例配置读写
java.rs         Java 配置段
launch.rs       launch 配置段、实例覆盖与启动 Options 转换
launcher.rs     启动器自身设置（更新渠道与启动检查开关；渠道默认跟随当前构建类型）
root.rs         Minecraft 根目录配置段
```

## 设计意图

### 唯一的配置读取层

这一层把配置翻译成各业务 crate 的 `*Options`，启动配置由 `Config::launch_options`
翻译成启动链 / 游戏参数 / 进程参数三份选项，以及生成参数用的游戏目录。配置的键、默认值与
用户可见含义在 `config/` 各段定义和根 README 里说明。

### 全局配置与实例覆盖

全局配置包含 `format` 与 `launch` / `accounts` / `javas` / `minecraft_roots` /
`minecraft_root` / `download` / `gtk4` / `launcher`。保存时先写临时文件再改名覆盖；配置按
字段 / 条目严格解析：坏字段回退默认值、动态表坏条目丢弃，未知字段与未知段忽略，其余配置
保留。读取发现需要恢复时先把原文件备份成同目录的 `dmcl.json.bak-*`，再把修复后的配置
写回；无法恢复的问题（读取失败、JSON 语法错误、顶层不是对象、`format` 不合法或高于当前
版本、缺少 `format`）回退默认值或当前格式后写回。备份失败时不覆盖原文件；问题、备份与
写回结果汇总成 `ConfigError` 由 CLI 打印到 stderr、GUI 弹窗提示。`format` 用于稳定版大
版本迁移，nightly 的日常结构变化靠严格解析失败后备份恢复，不为每次提交写迁移。微软凭据
存在系统钥匙串，配置里只写玩家名与 uuid。

实例配置位于 `versions/<version_name>/.dmcl/dmcl.json`，带自己的 `format`（缺失时按当前
版本恢复并产生警告）；`launch` 以全局配置为底逐字段覆盖（坏字段与失效的账户 / Java 选择都
回退全局值，合法覆盖保留），`instance.category` 记录分类。异步读取实例配置（CLI / GUI 启动、
实例设置页初始化）时先取得该实例的 `dmcl_game::InstanceLock`，发现恢复需要先备份原文件，再
写回字段级修复（移除坏字段与未知项、删除未知段、补齐 `format`）；JSON 语法错误、顶层不是
对象、`format` 不兼容或读取失败时写回只含当前 `format` 的默认实例配置。同步展示读取只在
内存中解析恢复，不备份、不写回；设置页打开时的异步读取负责修复。实例配置的各类异步写入与
自动修复都共用同一把实例锁，与同一实例的安装 / 更新 / 启动串行化。写入前校验格式版本，
无法解析、缺少 `format` 或版本不兼容时拒绝覆盖已有原文件（新建文件写入当前 `format`）。

### 根目录与 Java 缓存

应用层取用根目录时才把「名字 → 路径」绝对化，读取与整体保存不会改写路径写法。`minecraft_root`
只决定启动时默认打开哪个根目录，CLI 的 `--root` 只影响本次运行。

`java search` 与首选项里的搜索会扫描本机，按路径去重后把路径 / 大版本 / 架构合并进全局
`javas`；之后启动只读这份缓存。`javas` 里存的是 java / javaw 可执行文件所在的目录，
执行时再拼上 `JAVA_EXECUTABLE`（Windows 上是 `javaw.exe`）。搜索时 GUI 会探测现有条目并
直接删除无法执行或版本不可用的，CLI 需要 `--prune` 才删除，`--dry-run` 只打印将要新增与
移除的条目。CLI 启动只认配置，不会扫描或下载；GUI 没有可用条目或没有匹配版本时会先扫描
本机，仍没有则下载 Mojang JRE 并写回配置。安装器 processor 使用的 Java 与启动 Java 分开，
由 `download.java` 决定。
