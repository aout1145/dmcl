<p align="center">
  <img src="assets/logo.svg" width="200" alt="Dacite logo">
</p>

<p align="center">
  非官方 Minecraft 启动器，基于 Rust + GTK4，支持 Linux、Windows 和 macOS。
</p>

## 功能

### 多目录

同时管理多个 Minecraft 目录，实例各自独立，互不影响。

<!-- ![多目录](assets/screenshots/directories.png) -->

### 多账户

多个微软与离线账户并存，还可为每个实例单独指定账户。

<!-- ![多账户](assets/screenshots/accounts.png) -->

### 多任务

安装与启动等任务可同时运行，进度和日志随时可查，也能随时取消。

<!-- ![多任务](assets/screenshots/tasks.png) -->

### 实例级配置

内存、窗口、版本隔离、Java 等启动选项可按实例单独设置。

<!-- ![实例级配置](assets/screenshots/instance-settings.png) -->

### 一键安装

原版与 Forge / Fabric / NeoForge / OptiFine 一键安装，装好即可启动；老版本自动应用
「中文输入补丁」。

<!-- ![一键安装](assets/screenshots/install.png) -->

### Java 管理

无需手动配置，启动器会自动选择合适的 Java。

<!-- ![Java 管理](assets/screenshots/java.png) -->

### 更新检查

启动时自动检查新版本，可在首选项里切换稳定版与 Nightly 渠道；发现更新后弹窗前往发布页面下载，
也可选择不再提示。构建时设置 `DMCL_OS_MANAGED_UPDATES=1` 可改为由操作系统管理更新。

<!-- ![更新检查](assets/screenshots/update.png) -->

### 崩溃分析

游戏异常退出时给出可能原因，并可导出诊断包。

<!-- ![崩溃分析](assets/screenshots/crash-report.png) -->

### 界面

轻量原生界面，支持深色模式、自定义强调色和字体大小。

<!-- ![界面](assets/screenshots/ui.png) -->

## 命令行

`dacite` 也可以作为命令行工具使用：

```bash
dacite account login                   # Microsoft 设备代码登录
dacite install 1.20.1 --fabric
dacite launch 1.20.1
```

完整命令和参数见 `dacite --help`。全局配置保存在 `<系统配置目录>/dmcl/dmcl.json`。

## 构建与运行

需要稳定版 Rust、GTK ≥ 4.22 与 libadwaita ≥ 1.9，图形界面由 cargo feature `gtk4` 门控：

```bash
cargo build --release --features gtk4
./target/release/dacite
```

各平台的依赖安装、工具链和编译期选项见 [ARCHITECTURE.md](ARCHITECTURE.md#构建)。

## 第三方素材

`crates/dmcl/src/gui/gtk4/assets/icons` 里的方块与加载器图标取自
[Minecraft Wiki](https://minecraft.wiki)、[NeoForged](https://neoforged.net) 和
[OptiFine 官网](https://optifine.net)，版权归各自作者与 Mojang / Microsoft 所有，不适用
本项目的 GPL 许可。

`crates/dmcl-lwjgl2-ime-fix` 在构建时从
[lwjgl2-ime-fix](https://github.com/aout1145/lwjgl2-ime-fix) 的 release 取回统一 installer
jar 并嵌入二进制；安装时由它生成改写过的 LWJGL 2.9.x 类（LWJGL 以 BSD-3-Clause 发布）。

`assets/icon.svg` 与 `assets/logo.svg` 中的材质取自
[TerraFirmaCraft TNG](https://github.com/TerraFirmaCraft/TerraFirmaCraft)（EUPL-1.2），
「Dacite」字样使用 Minecraft 原版 `ascii.png` 的字形，版权分别归 TFC 作者和 Mojang /
Microsoft 所有。

## 许可

GPL-3.0-or-later。
