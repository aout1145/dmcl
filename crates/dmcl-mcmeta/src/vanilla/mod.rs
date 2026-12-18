//! 原版 Minecraft 的元数据：版本 JSON、版本清单、资源索引、规则、Java 运行时。

pub mod asset;
pub mod jre;
pub mod manifest;
mod merge;
pub mod rules;
pub mod urls;
pub mod version;

pub use asset::{AssetIndexFile, AssetObject, object_path};
pub use jre::{
    JRE_MANIFEST_URL, JreAvailability, JreFileDownloads, JreFileType, JreManifest, JreManifestRef,
    JreRuntimeEntry, JreRuntimeFile, JreRuntimeManifest, JreRuntimeVersion, current_jre_platform,
    jre_platform_key,
};
pub use manifest::{LatestVersions, VersionManifest, VersionManifestEntry};
pub use merge::{combine_libraries, same_rules, version_is_higher};
pub use rules::{OsRule, Rule, RuleAction, RuleContext, VersionRange, check_rules, rules_allow};
pub use urls::{asset_object_url, maven_library_url};
pub use version::{
    Argument, Arguments, Artifact, AssetIndexRef, Extract, JavaVersion, Library, LibraryDownloads,
    Logging, LoggingClient, LoggingFile, RuledArgument, StringOrVec, VersionDownloads, VersionJson,
};
