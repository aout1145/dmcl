# 游戏设置表单

`pages/settings/game` —— 首选项里的「全局游戏选项」分类，以及可复用到实例设置的游戏设置
表单。整体设置页见 [../README.md](../README.md)，GTK4 约定见
[gtk4/README.md](../../../README.md)。

## 文件布局

```text
mod.rs                游戏设置的目标抽象与字段级改动
global.rs             全局落点：把改动写进共享配置
target.rs             实例落点：字段级覆盖写进实例 dmcl.json
page/mod.rs           可复用的 GameOptionsPage 表单：骨架、继承与写回
page/account.rs       账户分组
page/java.rs          Java 分组与后台探测
page/window.rs        窗口类型分组
page/quick_play.rs    快速游玩分组
page/game_integrity.rs 游戏完整性分组
page/game_args.rs     游戏参数分组
page/custom_info.rs   自定义信息分组
page/priority.rs      进程优先级分组
page/gpu.rs           显卡偏好分组
page/memory.rs        内存分组
page/jvm_args.rs      JVM 参数分组
page/jvm_compatibility.rs  JVM 兼容性分组
page/version_isolation.rs  版本隔离分组
```

## 设计约定

- **全局游戏选项**：`GameOptionsPage` 是可复用表单，只通过 `GameOptionsTarget` 读取当前
  生效的启动配置、提交字段级改动；全局 target 写入共享配置。控件改动立即更新模型，防抖后
  只提交本次改动的字段。表单按 `GameOptionGroup` 拆在 `page/` 下，每组持有自己的
  选择状态、探测缓存与控件，通过 `GroupView` 读取共享的启动配置与继承状态。
- 实例页的继承展示与写入都在表单这一层完成：每个分组提供「使用全局配置」的行，继承时展开
  行小字标注「使用全局配置」、输入控件变灰，继承行本身仍显示全局当前值；「自动选择」的 Java
  行显示按实例版本要求解析出的实际 Java。
- **展开式选择行**：列表项用 `ChoiceRow`，固定项用 `FixedRow`；两者激活后都自动收起所在的
  展开行。需要保留输入框的行显式 `keep_open`，分组里不再手写 `set_expanded(false)`。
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
