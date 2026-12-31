# 「整合包」新建实例页

`crates/dmcl-gtk4/src/pages/download/modpack` —— 从本地 Modrinth `.mrpack` 或 CurseForge
整合包 zip 创建实例。入口是主页「创建实例」对话框的「整合包」行。

## 设计约定

- 主页点击「整合包」先弹文件向导，选好文件后打开本页并在初始化时立即异步解析
  （`dmcl_modpack::resolve_local`）；整合包实例不追加默认内置补丁。解析中、失败和就绪三种
  状态用整页 `gtk::Stack` 切换：加载中整页等待状态、失败时整页错误 `AdwStatusPage`、成功时
  显示实例概要与信息卡片；旧响应按 generation 丢弃。
- 解析失败展示完整错误且安装按钮禁用；解析成功把整合包信息显示在信息卡片里，并把自动名称
  （`Modpack::suggested_name`）与整合包平台图标（`Modpack::icon`，没有时回退按加载器计算
  的自动图标）推给 `InstanceSummary`。
- 安装用 `dmcl_modpack::install_modpack_task` 构造任务图，走 `Shell::run_in_dialog` 与
  `PostInstall` 收尾；安装成功后才写分类与自定义图标。
- 整合包实例的版本隔离由配置层按 `.dmcl/modpack.json` 强制开启，本页不写实例配置。
