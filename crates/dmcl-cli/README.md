# dmcl-cli

`crates/dmcl-cli` —— 命令行前端。职责只有三件：把配置翻译成各 crate 的 `*Options`、
打印事件流、显示结果；业务逻辑都在 `dmcl-*` 里。配置由调用方从 `dmcl-config` 读好后传入，
本 crate 不直接打开配置文件，需要写回时通过 `Config` 的保存接口完成。界面语言为中文，
命令名、参数名、配置键保持英文。

## 文件布局

```text
lib.rs          命令定义、本地化与分发
progress.rs     终端进度
cancel.rs       Ctrl-C 取消
commands/       install / install-modpack / launch / list / account / root / java 各子命令实现
```

## 设计意图

### 命令与本地化

CLI 用 `clap` derive 定义命令，命令定义、本地化与分发在 `lib.rs`，各命令实现按子命令拆在
`commands/` 下：`install.rs`、`install_modpack.rs`、`launch.rs`，`list/`（已安装版本与各来源的可用版本）、
`account/`、`root/`、`java/`。`gui` 子命令由应用入口 `dmcl` 处理，`dispatch` 收到它直接
报错。`dacite --version` 显示 `dmcl-config` 提供的完整版本号（nightly 构建带渠道标记与
提交时间，见 `dmcl-config` README）。

### 整合包安装

`dacite install-modpack <文件> [--name <名称>]` 解析本地 Modrinth `.mrpack` 或 CurseForge
整合包 zip，打印整合包摘要后提交安装任务；不追加默认内置补丁。CurseForge 清单在解析阶段
批量查询文件信息，缺少下载地址或文件不存在时直接报错并列出，不创建实例目录。

### 列表格式

所有列表统一为 `[* ]主名称  淡色说明`：只有当前 / 默认项带 `*`，其余行从行首开始。
版本列表从旧到新输出，新版本落在终端底部，方便直接看到最新几项。

### 任务取消

`install` 与 `launch` 的任务图会把 Ctrl-C 转成取消：第一次取消并执行已登记的回滚（安装会
删掉本次新建的版本目录），再按一次直接退出；取消时退出码为 130。`install --force` 在安装前
删除同名的版本目录，用来重装或清理回滚失败留下的半成品。`launch` 启动游戏进程后不再等待它
退出，游戏继续继承当前终端的 stdout / stderr。
