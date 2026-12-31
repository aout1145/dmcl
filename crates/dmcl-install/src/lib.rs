//! 在磁盘上装出一个可玩的 Minecraft 版本：原版、Fabric、Forge、NeoForge、OptiFine，
//! 以及内置补丁（目前是 LWJGL 2.9.x 的中文输入补丁）。
//!
//! 这个 crate 只做「把版本装起来」，不做任何决策：
//!
//! * 装什么、从哪儿下 → 来自 [`dmcl_mcmeta`]（元数据）与 `dmcl_mirror::Source`（镜像 + 取数）；
//! * 怎么并发下 → 来自 [`dmcl_download`]；
//! * 这个版本应该有哪些文件、怎么补齐 → 来自 [`dmcl_game`]；
//! * 安装器 processor 用哪个 Java、缺 Java 时怎么装 → 来自 [`dmcl_java`]；
//! * 进度怎么报、任务怎么组图 → 来自 [`dmcl_task`]；
//! * 配置（`.`minecraft` 路径、镜像、并发度、是否跳过音乐）→ 由调用者通过
//!   [`InstallOptions`] 传入，**这个 crate 不读任何配置文件**。
//!
//! # 用法
//!
//! 直接拿现成的任务图（cli 走这条）：
//!
//! ```no_run
//! use std::sync::Arc;
//! use dmcl_game::GameFilesOptions;
//! use dmcl_install::{install_task, InstallOptions, InstallSpec, LoaderKind};
//! use dmcl_java::{JavaOption, JreAutoInstall};
//! use dmcl_mcmeta::os::Arch;
//! use dmcl_mcmeta::source::download_source;
//! use dmcl_mirror::MirrorPolicy;
//!
//! # async fn run() -> anyhow::Result<()> {
//! let game = GameFilesOptions::new(download_source(MirrorPolicy::MirrorFirst));
//! let java = Arc::new(JavaOption {
//!     path: "/usr/bin/java".into(),
//!     major: 17,
//!     arch: Arch::X86_64,
//! });
//! let options = Arc::new(InstallOptions::new(
//!     "/tmp/.minecraft",
//!     game,
//!     java,
//!     JreAutoInstall::new("/tmp/.minecraft/runtime"),
//! ));
//! let spec = InstallSpec::new("1.20.1", "1.20.1")
//!     .with_loader(LoaderKind::Fabric, "0.15.0");
//!
//! install_task(options, spec)
//!     .run(|event| println!("{event}"))
//!     .await
//!     .map(|_| ())
//! # }
//! ```
//!
//! 或者自己拼图（gui 想自定义步骤时）：
//!
//! ```no_run
//! use std::sync::Arc;
//! use dmcl_game::{ensure_files, resolve_version, VersionRef};
//! use dmcl_mcmeta::source::official_source;
//! use dmcl_install::InstallOptions;
//! use dmcl_java::{JavaOption, JreAutoInstall};
//! use dmcl_mcmeta::os::Arch;
//! use dmcl_task::{TaskContext, TaskGraphBuilder};
//!
//! # async fn run() -> anyhow::Result<()> {
//! let java = Arc::new(JavaOption {
//!     path: "/usr/bin/java".into(),
//!     major: 17,
//!     arch: Arch::X86_64,
//! });
//! let options = InstallOptions::new(
//!     "/tmp/.minecraft",
//!     dmcl_game::GameFilesOptions::new(official_source()),
//!     java,
//!     JreAutoInstall::new("/tmp/.minecraft/runtime"),
//! );
//!
//! let mut builder = TaskGraphBuilder::new("补齐游戏文件");
//! let step = builder.step("下载");
//! let downloads = options.game.download_context(builder.progress());
//! let sink = builder.add(step, "下载游戏文件", (), dmcl_task::task_fn(move |_: (), ctx| {
//!     let options = options.clone();
//!     let downloads = downloads.clone();
//!     async move {
//!         let version = resolve_version(&VersionRef::new("/tmp/.minecraft", "1.20.1")).await?;
//!         ensure_files(&version, &options.game, &downloads, &ctx).await
//!     }
//! }));
//! builder.build(sink)?.run(|_| {}).await?;
//! # Ok(())
//! # }
//! ```
//!
//! # 设计要点
//!
//! * 「这个版本由哪些文件组成」与「缺了什么」由 [`dmcl_game`] 负责，安装器只负责
//!   原版元数据、加载器与版本目录的原子性；
//! * [`install_task`] 是**版本级原子**的：版本目录已存在就直接报错；只有占用成功后才走到
//!   `on_rollback` 登记中止回滚，失败或被取消时删掉本次新建的 `versions/<名称>`，共享的
//!   `libraries/` / `assets/` 作为校验缓存保留；
//! * [`update_patches_task`] / [`update_loaders_task`] 调整已安装实例的补丁：以
//!   `.dmcl/patches.json` 里的原版快照为基底，按目标顺序复用或重新安装加载器 / 内置补丁，
//!   其余原始 patch 原样应用，最后重写版本 JSON 与安装历史；
//! * Forge / NeoForge 的 processor 用 [`dmcl_task::CommandTask`] 跑，
//!   因此安装器的输出会作为日志事件流出来。

mod archive;
pub mod io;
mod loader;
pub mod options;
mod patch;
pub mod spec;
mod support;
mod update;
pub mod vanilla;

pub use io::{write_json_safe, write_safe};
pub use loader::{fabric, forge, neoforge, optifine};
pub use options::InstallOptions;
pub use patch::lwjgl2_ime_fix;
pub use patch::{
    BuiltinPatch, BuiltinPatchContext, BuiltinPatchTask, builtin_patch, builtin_patches,
    default_builtin_patches, is_reserved_patch_id,
};
pub use spec::{
    BuiltinPatchRequest, InstallGraph, InstallOutcome, InstallSpec, InstallTask, LoaderKind,
    LoaderRequest, default_version_name, install_task, install_task_with, validate_version_name,
};
pub use support::LoaderAvailability;
pub use update::{
    LoaderUpdate, PatchRequest, PatchUpdate, UpdateGraph, update_loaders_task,
    update_loaders_task_with, update_patches_task, upgrade_builtin_patches_task,
};
pub use vanilla::{LAUNCHER_PROFILES_JSON, download_vanilla, generate_launcher_profiles};
