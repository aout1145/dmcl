# 游戏设置表单

`pages/settings/game` —— 首选项里的「全局游戏选项」分类，以及可复用到实例设置的游戏设置
表单。整体设置页见 [../README.md](../README.md)，GTK4 约定见
[gtk4/README.md](../../../../README.md)。

## 文件布局

```text
mod.rs                    游戏设置的目标抽象、字段级改动与账户 / 窗口等纯辅助函数
global.rs                 全局落点：把改动写进共享配置
target.rs                 实例落点：字段级覆盖写进实例 dmcl.json，写盘作为 SaveTask 交给页面执行
page/mod.rs               可复用的 GameOptionsPage 表单：视图、分组子组件装配、消息处理与账户 / Java 列表
page/state.rs             纯表单状态机：启动配置、继承覆盖、待写回字段与各组状态转换
page/sync.rs              父组件到各分组子组件的快照同步、防抖写回、Java 探测与自动内存计时
page/account.rs           账户分组的账户表与选择行（不持有控件）
page/java.rs              Java 分组的 JavaChoices、自动选择文案与探测路径调度
page/window.rs            窗口类型分组组件
page/quick_play.rs        快速游玩分组组件
page/game_integrity.rs    游戏完整性分组组件
page/game_args.rs         游戏参数分组组件
page/custom_info.rs       自定义信息分组组件
page/priority.rs          进程优先级分组组件
page/gpu.rs               显卡偏好分组组件
page/memory.rs            内存分组组件与自动内存纯计算
page/jvm_args.rs          JVM 参数分组组件
page/jvm_compatibility.rs  JVM 兼容性分组组件
page/version_isolation.rs 版本隔离分组组件
```

## 设计约定

- **全局游戏选项**：`GameOptionsPage` 是完整 `Component`，只通过 `GameOptionsTarget` 读取
  当前生效的启动配置、提交字段级改动；全局 target 写入共享配置。未提交的改动、覆盖集合和
  继承集合集中在纯状态模块 `page/state.rs` 的 `FormState` 中，不依赖 GTK；控件改动立即
  更新模型，400ms 防抖后只提交本次改动的字段。
- **子组件单向数据流**：除账户和 Java 列表外，每个分组是根控件为 `AdwExpanderRow` 的
  子组件；父页面持有 `Controller`，用 Init 快照与 `Sync` 消息向下推只读状态，用 Output
  把继承与选项动作交回父页面。分组组件不保存其他分组的业务状态，也不直接修改配置。
- **Java 探测与写回**：`JavaChoices::probe_missing` 只返回可见时需要探测的绝对目录路径并
  标记在途；页面用 `oneshot_command` 探测，结果经 `CommandOutput` 回到 `update_cmd` 后
  调用 `apply_probe`。实例覆盖层写盘返回 `SaveTask`，由页面后台命令执行并在完成时通知
  target 更新乐观状态；失败用页面 toast 提示。
- **受控输入**：Model 保存文本 / 数值。文本输入框不把用户输入回写控件，只在外部同步
  改写文本时通过 `PendingText` 回填并用 `#[block_signal]` 屏蔽信号，避免消息延迟时旧值
  覆盖新输入并移动光标；数值框用 `#[track = "布尔表达式"]` 比较当前控件值并屏蔽程序回填
  信号。不使用 `Cell<bool>` 同步标志。`JvmArgsGroup` 的一次性聚焦请求在 `post_view`
  消费，因为它不是 `view!` 属性。
- 实例页的继承展示与写入都在表单这一层完成：每个分组提供「使用全局配置」的行，继承时展开
  行小字标注「使用全局配置」，依赖模式的输入控件变灰、自由文本输入框编辑即自动转为实例
  覆盖，继承行本身仍显示全局当前值；「自动选择」的 Java 行显示按实例版本要求解析出的实际
  Java。
- **展开式选择行**：列表项用 `ChoiceRow`，固定项行直接写在各自分组组件的 `view!` 里；
  激活后大多自动收起所在的展开行，需要保留输入框的行不收起。分组里不再手写
  `set_expanded(false)`。
- **JVM 参数与兼容性**：`additional_jvm` 为 `null` 表示使用默认参数，空串表示自定义但未填写；
  「JVM 兼容性」决定启动时是否校验所选 Java 的版本与架构，以及「自动选择」找不到合适 Java 时
  是否下载 JRE；已指定具体 Java 时只检查、不替换（选「忽略」则跳过检查）。
- **显卡偏好**：`prefer_discrete_gpu` 默认开启；Linux 启动时注入 PRIME 环境变量，Windows
  把本次实际启动的 Java 可执行文件写入
  `HKCU\Software\Microsoft\DirectX\UserGpuPreferences`（`GpuPreference=2;`），关闭时不改
  注册表，macOS 不显示该分组。
- **游戏完整性**：决定启动时是否检查 / 补全版本文件。「仅检查」在不完整时提示并由用户决定
  是否继续；只有「检查并补全」会下载缺失文件与 natives jar。安装流程已按当前平台下载
  natives jar。
- **自定义信息**：`custom_info` 是传给 `--versionType`、显示在游戏主菜单的版本类型；默认
  `Dacite`，为空时沿用版本 JSON 的 `type`。
