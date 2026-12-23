# 设置页

`pages/settings` —— 主菜单里的「首选项」与主页每个实例的「实例设置」。两者都是仿 GNOME
设置的左右分栏：左侧分类列表，右侧显示当前分类的内容。整体架构与实现约定见
[gtk4/README.md](../../README.md)。

首选项包含「Minecraft 目录」「账户」「Java 管理」「全局游戏选项」「外观」「下载」和「启动器」。
实例设置复用全局游戏选项的表单，并为单个实例提供实例信息、调整（加载器与补丁）与内容管理。

## 目录与文档

- `launcher/`：`PreferencesPage` 分栏与首选项各分类，见
  [launcher/README.md](launcher/README.md)。
- `game/`：可复用的游戏设置表单与全局 / 实例两个落点，见
  [game/README.md](game/README.md)。
- `instance/`：实例设置页、实例分类、调整与通用内容页，见
  [instance/README.md](instance/README.md)。
- `common/`：首选项与实例设置共用的小组件，见 [common/README.md](common/README.md)。

## 设计约定

- 首选项只从全局 `ConfigStore` 读取，写只走 `update`；分类不持有 `Config` 副本。根组件转发
  配置变更时，各分类重新读取。
- 首选项各分类的模态对话框是独立组件，由分类页面持有控制器并在关闭后释放；复杂输入、
  校验与草稿状态拆在各自的纯状态模块里，视图用状态驱动绑定。
- 目录页与账户页也被首次启动向导复用，行为保持一致。
- 首选项常驻：重复触发只聚焦已有标签，关闭标签只清空标签句柄，组件和页面状态继续保留。
