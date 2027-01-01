# 「自定义」新建实例页

`crates/dmcl-gtk4/src/pages/download/custom` —— 「下载 / 自定义」页，也就是新建实例页。
下载域与公共组件见 [../README.md](../README.md)，整体架构见
[gtk4/README.md](../../../../README.md)。

## 模块

```text
mod.rs          页面组件、状态、init / update 与安装流程
message.rs      CustomMsg
versions.rs     Minecraft 版本清单的取数器与 VersionItem 适配
```

## 装配

`CustomPage` 由 `InstanceSummary`、Minecraft 的 `VersionSelect` 与公共的 `LoaderSelector`
（Forge / Fabric / NeoForge / OptiFine）组成。打开页面时从主页传入 `Shell`、
该主页的根目录和已有分类拷贝；安装目标、实例是否已存在都只用这个 root。下载源与安装参数
从全局共享配置现读，页面不持有 `Config` 副本。

## 设计约定

- **页面布局**：内容在滚动区内用 `AdwClamp` 居中限宽（最大 700），边距统一
  24；宽窗口下表单不铺满整页，窄窗口自动回落。
- **自动命名与图标**：MC 或加载器选择变化后，用 CLI 与 GUI 共用的命名规则算默认名，推给
  `InstanceSummary`。自动图标按 Forge / NeoForge / Fabric > OptiFine > 原版类型的优先级
  选择；原版正式版、快照版、远古版分别是草方块、命令方块、远古圆石，还没选 MC 版本时显示
  草方块。用户改过名称 / 图标后不再自动覆盖。
- **名称校验**：格式校验、`versions/<名称>` 冲突检查与按钮可用性都在 `InstanceSummary`
  内完成；最终的同名 / 非法名称仍由 `install_task` 把关。
- **加载器显示范围**：没选 MC 版本时所有行隐藏；选中后按 `LoaderKind::availability`
  （只看版本发布时间）决定：不支持的隐藏，支持但不能自动安装的保留并置灰，只有能自动
  安装的行才去取版本列表。1.6 之前的 Forge / OptiFine 属于后一种。
- **加载器互斥**：互斥关系来自 `dmcl-install` 的补丁元数据（`LoaderKind::patch_conflicts` /
  `conflicts_with`）。Forge 可与 OptiFine 叠加，Fabric / NeoForge 与两者都冲突；调整组合
  只改 `dmcl-install` 里的表。冲突行由公共的 `LoaderSelector` 禁用并提示「与 xx 冲突」。
- **版本适配**：`versions.rs` 与公共加载器选择器里的纯函数把各数据源转成统一的
  `VersionItem`，负责最新 / 推荐徽标、MC 类型合并、Forge 展示版本与安装 id 的区分、
  右侧发布时间（MC 的 releaseTime / Forge 的 modified）与 OptiFine 推荐 Forge 版本等。
  Forge 的「最新 / 推荐版本」置顶徽标来自官方 promotions，与版本列表并行取；取不到时
  回退为列表第一条与 `branch == "recommended"`。空列表是常态，走「无可用版本」而不是错误。
- **安装**：点击安装后按装配态组 `InstallSpec`，并按所选 Minecraft 版本的发布时间启用
  默认内置补丁（不占加载器行，例如可用的 LWJGL2 IME Fix）；用 `Shell` 跑 `install_task`
  并弹出单任务状态对话框，页面立即关闭；任务结果在单任务状态对话框里看，完整记录保留在
  任务列表。安装成功后的分类与自定义图标
  收尾由独立的 `PostInstall` 组件经 `CommandOutput` 完成，它通过输出流持有自己的运行时，
  因此能在安装页关闭后继续执行并自动结束。分类非空时写进该实例的 `dmcl.json`，
  `instance.icon` 写入所选图标（自动为 `null`、内置图标写对应值、自定义为 `"custom"`）；
  自定义图片转成 `versions/<名称>/logo.png`。失败 / 取消时安装链已回滚，分类和
  图标都不写。在线整合包导入传入的临时归档目录也在安装任务结束后由 `PostInstall` 清理。
