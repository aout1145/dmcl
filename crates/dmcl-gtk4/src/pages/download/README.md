# 下载域

`crates/dmcl-gtk4/src/pages/download` —— 新建实例页、通用内容下载页及其公共组件。
整体架构见 [gtk4/README.md](../../../README.md)。

- `custom/`：「自定义」新建实例页：用户选 MC 版本与可选的加载器，填名称后跑安装任务。
- `modpack/`：整合包导入模态对话框与在线整合包浏览页：导入本地 `.mrpack` / CurseForge zip，
  或在线浏览后下载到临时目录再走同一个导入对话框安装，见 [modpack/README.md](modpack/README.md)。
- `content/`：通用内容下载页：组合 `pages/browse/content` 的在线浏览组件，经统一内容更改
  确认后提交安装任务，见 [content/README.md](content/README.md)。
- `common/`：两个页面与实例设置页共用的下载域组件。

## 文件布局

```text
download/
├── common/
│   ├── mod.rs                导出与共用样式
│   ├── instance_summary.rs   实例概要：图标 / 名称 / 分类 / 安装按钮
│   ├── loader_select.rs      加载器行集合：取数、显示范围与冲突
│   ├── post_install.rs       安装后收尾：分类、图标与临时归档清理
│   └── version_select.rs     版本下拉：条目类型、过滤、组件与工厂行
├── custom/                   见 custom/README.md
├── modpack/                  见 modpack/README.md
└── content/                  见 content/README.md
```

## 数据流

```text
CustomPage
├── InstanceSummary       名称 / 分类 / 图标 / 安装按钮
├── VersionSelect         Minecraft 版本
└── LoaderSelector        Forge / Fabric / NeoForge / OptiFine
        │
        ▼
  自动命名 / 图标 / 冲突检查 / InstallSpec
        │
        ▼
  Shell::run_in_dialog(install_task) → 单任务状态对话框 → 关闭页面
        │
        ▼
  PostInstall（脱离页面生命周期）→ 安装成功后写分类与自定义图标
```

页面拥有联动与安装流程，见 [custom/README.md](custom/README.md)。`InstanceSummary`、
`VersionSelect` 与 `LoaderSelector` 位于 `common/`；`InstanceSummary` 只用于下载页，
`VersionSelect` 是两者的选择行，`LoaderSelector` 被下载页与实例设置页共用。分类选择器在
`widgets/category_picker.rs`，两个页面共用。

公共组件都采用状态驱动写法：状态与派生值放在 Model，界面用 `view!` 刷新，后台取数通过
完整 `Component` 的 `CommandOutput` 命令回传；Model 不保存普通 GTK 控件句柄。

## InstanceSummary

图标 + 名称 + 分类 + 安装按钮。点击实例图标打开模态对话框，以三个单选项选择来源：
「自动」右侧预览按版本类型与加载器计算的图标；「内置」选中后在同一个选项卡片内、
「内置」行和「自定义」行之间直接展开一行 7 个图标；「自定义」已有图片时右侧显示预览
并可点击重新选择，没有图片时切到自定义即弹出文件选择器。选择后立即生效但对话框保持打开，
关闭对话框即结束（内置图标在网格中点选具体图标后生效）。安装成功后把选择写入实例元数据
的 `instance.icon`：
自动为 `null`、内置图标写对应值、自定义写 `"custom"` 并把图片转成 `logo.png`（整合包自带
平台图标时自动模式也保留为自定义图标）。预览按原比例完整显示，不裁成圆形。
名称与图标都有「当前值 + 用户是否改过」两个状态：外部推自动值时只在用户没改过时生效，
用户改过就永不覆盖；名称清空视为从未编辑，自动命名重新接管。

名称输入框只在自动命名或清空空白输入时由程序回填，不把用户输入写回控件，避免覆盖新输入
并移动光标；名称的格式校验、`versions/<名称>` 冲突检查与安装按钮可用性都由 Model 方法
实时派生；页面只告诉它「名称之外的条件是否满足」。

## LoaderSelector

加载器行集合：按 `LOADER_KINDS` 顺序为每种加载器创建一行 `VersionSelect`，负责各数据源的
取数与条目适配、搜索框配置，以及 `LoaderKind::conflicts_with` 冲突检查。`set_minecraft` 按 MC 版本与发布时间统一计算每行加载器的显示 / 置灰 / 隐藏和
取数上下文；冲突行禁用并提示「与 xx 冲突」，取消另一项后恢复。安装页与实例设置页都使用
同一套行逻辑，区别只在安装页从空选择开始并可自选 MC 版本，实例设置页传入已安装的加载器
选择且 MC 版本固定。页面通过初始化回调接收选择变化，并读取当前选中项；行的摆放与后续
安装 / 应用流程仍由页面负责。

## VersionSelect

通用版本选择器：取数器、筛选 chips、是否显示搜索框全部由页面注入，组件不认识 Minecraft。
支持空闲 / 加载中 / 就绪 / 空 / 失败五种状态；选中后收起，加载器行可取消选择。页面通过
输入消息设置上下文、冲突状态与行可用性（显示 / 置灰 / 隐藏），组件通过输出消息上报选择
变化；置灰或隐藏时会清掉当前选择。

- 列表按数据源顺序展示，带徽标的条目进入置顶区，同时仍保留在完整列表中；置顶行在版本名
  右侧以小字显示徽标、不显示类型 chip，完整列表中的普通行在版本名右侧以小字显示类型
  chip；每行最右侧显示发布时间等小字（数据源没有则留空）。搜索框是否显示由页面按行配置，
  搜索对 id 与展示文案做大小写不敏感匹配。筛选 chips 是工厂行，显示状态由 Model 驱动。
- 取数走完整组件的 `CommandOutput` 命令并带代际计数，上下文变化后旧响应直接丢弃；换上下文
  或旧选择不在新列表中时清空选择。实例设置页可先用初始选择指定已安装版本，这类选择即使不在
  远程列表里也保留。
- 过滤是纯函数并保持数据源顺序；选中标记只更新真正变化的两行，避免大列表整表重绘。
- 展开状态由 Model 驱动，自动展开只消费一次，用户手动收起后不会被后续状态同步重新展开。
- 用 `AdwExpanderRow` 承载展开内容，而不是 `AdwComboRow`：后者放不下分节标题与 chips。
