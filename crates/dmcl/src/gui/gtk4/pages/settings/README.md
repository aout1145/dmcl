# 设置页

`pages/settings` —— 主菜单里的「首选项」与主页每个实例的「实例设置」。两者都是仿 GNOME
设置的左右分栏：左侧分类列表，右侧显示当前分类的内容。

首选项包含「Minecraft 目录」「账户」「Java 管理」「全局游戏选项」「外观」和「下载」。
实例设置的侧栏分两组：「实例」「启动选项」「补丁」与「模组」「资源包」「光影包」「存档」；
「实例」管理图标、名称、分类、加载器和删除，「启动选项」复用全局游戏选项的表单，每个字段
既可以继承全局值，也可以单独覆盖，「补丁」管理加载器 / 内置 / 用户补丁的启用与顺序，
「模组」「资源包」「光影包」用通用内容页列出游戏目录里的对应内容，存档尚未接入。

## 结构

`PreferencesPage` 用 `AdwNavigationSplitView` 做常驻双栏：左栏按组分三个列表，右栏是
`GtkStack`，选中分类就切换到对应页面。分类实现在 `launcher/` 和 `game/`，可复用的交互放在
`common/`；实例设置页在 `instance/`：

```text
common/account_display.rs  账户的 ID、类型文案与占位头像文字
common/choice_row.rs       展开式选择行的列表项（ChoiceRow）
common/fixed_row.rs        展开式选择行的固定项（FixedRow）
common/drag_list.rs        通用拖动排序
common/java_cache.rs       Java 探测结果缓存
common/java_display.rs     Java 标题 / 供应商 / 架构的展示文案
launcher/mod.rs            分栏、分组侧栏、右栏切换
launcher/account.rs        账户分类
launcher/appearance.rs     外观分类
launcher/directory.rs      Minecraft 目录分类
launcher/download.rs       下载分类
launcher/java.rs           Java 分类
game/mod.rs                游戏设置的目标抽象与字段级改动
game/global.rs             全局落点：把改动写进共享配置
game/target.rs             实例落点：字段级覆盖写进实例 dmcl.json
game/page/mod.rs           可复用的 GameOptionsPage 表单：骨架、继承与写回
game/page/account.rs       账户分组
game/page/java.rs          Java 分组与后台探测
game/page/window.rs        窗口类型分组
game/page/quick_play.rs    快速游玩分组
game/page/game_integrity.rs 游戏完整性分组
game/page/game_args.rs     游戏参数分组
game/page/custom_info.rs   自定义信息分组
game/page/priority.rs      进程优先级分组
game/page/gpu.rs           显卡偏好分组
game/page/memory.rs        内存分组
game/page/jvm_args.rs      JVM 参数分组
game/page/jvm_compatibility.rs  JVM 兼容性分组
game/page/version_isolation.rs  版本隔离分组
instance/mod.rs            实例设置页：两组侧栏、内容切换、标签标题与页面输出
instance/general.rs        「实例」分类：图标、名称、分类、加载器与删除
instance/files.rs          实例目录重命名与删除
instance/loaders.rs        从 dmcl-patches 读取补丁状态与当前加载器
instance/patches.rs        「补丁」分类：列表、拖动排序、内置开关、导入 / 移除与统一应用
instance/content.rs       通用内容页：模组 / 资源包 / 光影共用，按 ContentSpec 区分
```

## 设计约定

- 首选项只从全局 `ConfigStore` 读取，写只走 `update`；分类不持有 `Config` 副本。根组件转发
  配置变更时，各分类重新读取。
- 目录页与账户页也被首次启动向导复用，行为保持一致。
- **目录**：名称非空且不重名，路径必须是存在的目录；改名保持顺序、默认目录跟着改名；拖动
  只改顺序；删除时至少保留一个目录，默认目录被删后回退到剩下的第一项。目录名
  同时是主页名，改名 / 改路径 / 删除要重启后才反映到已有主页。
- **账户**：支持离线账户与 Microsoft 账户；微软凭据存系统钥匙串，保存成功后配置才写入。
  没有默认账户时新账户自动成为默认；删除默认账户后回到未选择。
- **Java**：页面只管理可用 Java，默认 Java 在「全局游戏选项」里选。搜索本机后按路径去重
  合并进配置；首次显示时才在后台探测，结果进入共享缓存，不写回配置。
- **下载**：镜像策略、并发、分块、重试和安装器 Java 都直接对应 `download` 段；改动先留在
  页面内，防抖后整段写回共享配置。安装器 Java 与游戏设置共用展开式选择行，只影响安装流程的
  processor，不影响启动。
- **外观**：三色样张选择跟随系统 / 浅色 / 深色，写进 `gtk4.theme`；强调色用九色样张加
  「跟随系统」，写进 `gtk4.accent`。选定后立即应用，启动时在构建窗口前按配置恢复，避免
  先画一帧系统样式。强调色样张分两行排列，窄窗口下也不会把页面撑宽。「文字」组的字体大小
  写进 `gtk4.font_scale`，按系统字号的百分比缩放，立即生效。「渲染（实验性）」组写进
  `gtk4.renderer`（自动 / OpenGL / Vulkan / 软件），启动时在 GTK 初始化前注入
  `GSK_RENDERER`，`dacite gui --renderer` 可只覆盖本次运行；Windows 上的 GPU 选项还会
  追加 `GDK_DEBUG=dcomp`。只能下次启动生效，行副标题显示当前实际渲染器，所选渲染器没启用
  时能看出回落。
- **全局游戏选项**：`GameOptionsPage` 是可复用表单，只通过 `GameOptionsTarget` 读取当前
  生效的启动配置、提交字段级改动；全局 target 写入共享配置。控件改动立即更新模型，防抖后
  只提交本次改动的字段。表单按 `GameOptionGroup` 拆在 `game/page/` 下，每组持有自己的
  选择状态、探测缓存与控件，通过 `GroupView` 读取共享的启动配置与继承状态。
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
- **内容管理**：用同一个页面列出某一类内容，目录、扩展名、标题、空状态文案和占位图标由
  调用方通过 `ContentSpec` 传入；目前实例设置接入了模组、资源包和光影包。载入阶段先扫描
  本地文件，再按哈希一次性识别版本并批量取项目摘要，列表出现时名称、描述和在线版本已经
  就绪，本地元数据有版本时优先显示本地版本，名称右侧用小平号显示；图标取当前可视行及
  上下各半屏内的行，更远的等滚到附近再取，并发数与下载配置的 `max_connections` 一致，
  取到一行更新一行；清单
  `versions/<名称>/.dmcl/content/<类型>.json` 命中的文件单独放在最下面的「依赖」分组。游戏
  目录按实例的版本隔离设置计算，与启动流程一致；关闭版本隔离时只能管理共享的根目录，页面
  顶部提示版本隔离未开启，开启后可使用完整功能。分类显示时才扫描，隐藏期间的变更留到下次
  显示时补扫；内容目录用 notify 监听，增删或重写后自动重扫，临时文件不触发；资源包和光影包
  也认未打包目录。解析失败的文件用文件名占位。分组标题右侧可以直接打开内容目录；解析、
  图标解码和在线请求都在后台进行。
- **实例设置**：同一个 root + 实例名只保留一个标签，再次「管理」时聚焦已有标签；页面关闭
  即销毁。实例覆盖是字段级的：只写本次改动过的 `launch` 字段到实例 `.dmcl/dmcl.json`，未
  覆盖的字段继续继承全局；选「使用全局配置」就删掉对应键。是否覆盖以实例文件里出现的键
  为准，坏值也算覆盖，用户仍可用「使用全局配置」清掉。
- **实例分类**：图标写 `versions/<名称>/logo.png`，选「自动」就删掉该文件，由版本类型与
  加载器决定显示素材。分类写入实例 `.dmcl/dmcl.json` 的 `instance.category`；清空分类时删掉
  该键，`instance` 段空了整段删除。名称修改是目录重命名：同步 `<名称>.json` / `<名称>.jar`
  的文件名和版本 JSON 里等于旧名的 `id` / `jar`；`.dmcl/dmcl.json`、`logo.png` 等文件跟着
  目录移动，其它版本写在 `inheritsFrom` 里的引用不跟着改。重命名、删除、图标与加载器操作
  同一时间只允许一个；加载器页与补丁页的操作也互斥，运行中的实例也允许删除。
- **加载器**：只有版本 JSON 带 `dmcl-patches` 的实例可调整；以 `dmcl-patches[0]` 为原版快照，
  保留现有补丁顺序，未变化的加载器 patch 复用，新增 / 换版本的加载器重新安装，最后重写
  版本 JSON；历史里不再适用的内置补丁同时移除。界面直接复用下载域的 `LoaderSelector`：用实例的 Minecraft 版本与发布时间
  计算每行显示范围、取数上下文和搜索框等行为，与安装页完全一致，只是 MC 版本固定并带入
  已安装的初始选择。未变化时「应用」不可用，冲突行禁用并提示「与 xx 冲突」，取消原选择后
  恢复；加载器选择有未应用改动时切换分类或关闭标签先确认是否放弃。
- **补丁**：第一行固定为 Minecraft 原版快照，不可拖动；其后按应用顺序列出当前加载器 patch、
  内置补丁与用户导入的 JSON 补丁（`VersionJsonPatch`，含 `id` / 可读的 `name`），每行版本号
  放在标题右侧用小字显示（内置补丁同样显示自身版本），除 Minecraft 外都可拖动调整顺序；
  补丁间依赖只约束相对顺序（被依赖项必须在依赖者之前），违反依赖顺序的拖动会被忽略。
  加载器 patch 只展示和排序，增删 / 换版本仍在「实例」页；
  内置补丁按原版版本判断是否适用，适用但未应用的显示为关闭（例如可用的 LWJGL2 IME Fix），
  可用开关启用；用户补丁可导入、移除。历史里不再适用的内置补丁不在列表显示，应用时直接
  移除。改动先在页面积累，点「应用」从原版快照按列表顺序统一重建版本 JSON，启用的内置补丁
  此时运行安装任务；顺序未变、开关未改时「应用」禁用。内置补丁的版本落后或不再适用由启动器
  启动后的后台任务静默重装 / 移除，不会让页面初始状态变脏；只有用户调整顺序、开关、导入或
  移除后「应用」才可用。用户补丁与现有补丁 id 重复或占用加载器 /
  内置标识时拒绝导入；有未应用改动时切换分类或关闭标签先确认是否放弃。
- 实例页的继承展示与写入都在表单这一层完成：每个分组提供「使用全局配置」的行，继承时展开
  行小字标注「使用全局配置」、输入控件变灰，继承行本身仍显示全局当前值；「自动选择」的 Java
  行显示按实例版本要求解析出的实际 Java。
- 首选项常驻：重复触发只聚焦已有标签，关闭标签只清空标签句柄，组件和页面状态继续保留。
