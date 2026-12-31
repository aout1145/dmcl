//! 本地 Modrinth / CurseForge 整合包导入：清单解析、覆盖层提取、元数据与安装任务。
//!
//! 这个 crate 不读配置文件：整合包文件路径与已配置的在线内容提供方都由调用方传入。解析前不创建任何实例目录；安装通过 `dmcl-install` 的安装图扩展接口，
//! 与标准安装共用实例锁、下载进度与失败回滚。
//!
//! 各格式清单先解析成统一的 `ModpackManifest`，再由公共流程校验路径、归一化加载器并解析
//! 平台文件，最终得到统一的 [`Modpack`] 模型。

mod archive;
mod format;
mod install;
mod loader;
mod metadata;
mod model;
mod paths;
mod resolve;

pub use install::install_modpack_task;
pub use metadata::{
    MODPACK_METADATA_FORMAT, MetadataFile, MetadataLoader, ModpackMetadata, is_modpack_instance,
    metadata_path, read_metadata,
};
pub use model::{Modpack, ModpackFile, ModpackFormat, ModpackLoader, Overrides};
pub use resolve::resolve_local;
