# 整合包导入与在线浏览

`crates/dmcl-gtk4/src/pages/download/modpack` —— 本地整合包导入模态对话框与在线整合包浏览页。
入口是主页「创建实例」对话框的「导入」与「整合包」两行。

## 文件布局

```text
mod.rs                模块导出、本地整合包文件选择与临时归档下载准备
dialog.rs             导入整合包模态对话框：解析、实例概要与安装提交
browse.rs             在线整合包浏览页：检索选择、临时下载与打开导入对话框
```

## 设计约定

- 点击「导入」先弹文件向导，选好本地 `.mrpack` / CurseForge zip 后打开
  `ModpackImportDialog`；点击「整合包」打开 `ModpackBrowsePage` 标签页。
- 导入对话框初始化即异步解析（`dmcl_modpack::resolve_local`）；整合包实例不追加默认内置
  补丁。解析中、失败和就绪三种状态用 `gtk::Stack` 切换：加载中等待状态、失败时错误
  `AdwStatusPage`、成功时显示实例概要与信息卡片；旧响应按 generation 丢弃。解析失败展示
  完整错误且安装按钮禁用；解析成功把自动名称（`Modpack::suggested_name`）与整合包平台图标
  （`Modpack::icon`，没有时回退按加载器计算的自动图标）推给 `InstanceSummary`。
- 安装用 `dmcl_modpack::install_modpack_task` 构造任务图，走 `Shell::run_in_dialog` 与
  `PostInstall` 收尾；提交后对话框关闭，安装成功后才写分类与自定义图标。安装配置读取失败
  在对话框内联显示错误。
- 在线整合包浏览页复用 `pages/browse/content` 的 `ContentBrowser`（`Modpack`，不传实例扫描
  上下文）。用户选中版本后，用 `Shell::run_in_dialog` 把主文件下载到系统临时目录下的唯一
  子目录；下载完成后打开同一个导入对话框，下载失败或取消则留在浏览页提示；提交安装后关闭
  浏览页标签。在线导入把选中的平台项目 id、版本 id、项目页链接与项目图标地址作为
  `ModpackOrigin` 传给导入对话框并写入实例元数据；本地导入没有来源信息。
- 在线下载的临时归档目录在未安装就关闭导入对话框时删除；提交安装后交给 `PostInstall`，
  等安装任务结束后再删除（安装覆盖层仍需读取原归档）。本地导入不清理用户文件。
- 整合包实例的版本隔离由配置层按 `.dmcl/modpack.json` 强制开启，本模块不写实例配置。
