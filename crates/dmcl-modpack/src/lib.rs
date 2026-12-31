//! 本地 Modrinth / CurseForge 整合包导入、元数据与已有实例升级。
//!
//! 这个 crate 不读配置文件：整合包文件路径与已配置的在线内容提供方都由调用方传入。解析前不创建任何实例目录；安装通过 `dmcl-install` 的安装图扩展接口，
//! 与标准安装共用实例锁、下载进度与失败回滚；升级复用加载器更新图追加整合包步骤。
//!
//! 各格式清单先解析成统一的 `ModpackManifest`，再由公共流程校验路径、归一化加载器并解析
//! 平台文件，最终得到统一的 [`Modpack`] 模型。

mod archive;
mod format;
mod hash;
mod install;
mod loader;
mod metadata;
mod model;
mod paths;
mod resolve;
mod update;

pub use install::install_modpack_task;
pub use metadata::{
    MODPACK_METADATA_FORMAT, MetadataFile, MetadataLoader, ModpackMetadata, is_modpack_instance,
    metadata_path, read_metadata,
};
pub use model::{Modpack, ModpackFile, ModpackFormat, ModpackLoader, ModpackOrigin, Overrides};
pub use resolve::resolve_local;
pub use update::{ensure_compatible, update_modpack_task};
