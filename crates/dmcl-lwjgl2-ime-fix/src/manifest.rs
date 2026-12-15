//! lwjgl2-ime-fix 的 `manifest.json`（`schema: 1`）：下载的补丁组件与生成产物的参考信息。

use std::collections::BTreeMap;

use serde::Deserialize;

/// 整份 manifest。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub downloads: Downloads,
    /// 完整替换文件的参考信息，按 LWJGL 版本线排列；启动器不嵌入这些文件。
    #[serde(default)]
    pub generated: BTreeMap<String, Generated>,
}

/// 需要下载的补丁组件。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Downloads {
    /// 版本线 -> 类补丁 jar。
    pub class_patches: BTreeMap<String, ClassPatch>,
    /// `"x86" | "x64"` -> Windows 辅助 DLL。
    pub windows_helpers: BTreeMap<String, WindowsHelper>,
}

/// 类补丁 jar 的元数据。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct ClassPatch {
    pub artifact: String,
    pub size: u64,
    pub sha1: String,
    /// 补丁覆盖的 class 条目。
    #[serde(default)]
    pub classes: Vec<String>,
}

/// Windows 辅助 DLL 的元数据。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct WindowsHelper {
    pub artifact: String,
    pub size: u64,
    pub sha1: String,
}

/// 一条版本线的完整替换文件。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Generated {
    pub lwjgl: GeneratedFile,
    #[serde(rename = "natives-linux")]
    pub natives_linux: GeneratedFile,
    #[serde(rename = "natives-windows")]
    pub natives_windows: GeneratedFile,
}

/// 一个完整替换文件的元数据。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GeneratedFile {
    pub artifact: String,
    pub size: u64,
    pub sha1: String,
}

/// 解析 manifest 文本。
pub fn parse(text: &str) -> serde_json::Result<Manifest> {
    serde_json::from_str(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_one_has_class_patches_helpers_and_generated_files() {
        let text = r#"{
            "schema": 1,
            "downloads": {
                "class_patches": {
                    "2.9.1": {"artifact": "a.jar", "size": 1, "sha1": "x", "classes": ["A.class"]}
                },
                "windows_helpers": {
                    "x86": {"artifact": "h86.dll", "size": 2, "sha1": "y"},
                    "x64": {"artifact": "h64.dll", "size": 3, "sha1": "z"}
                }
            },
            "generated": {
                "2.9.1": {
                    "lwjgl": {"artifact": "full.jar", "size": 4, "sha1": "a"},
                    "natives-linux": {"artifact": "linux.jar", "size": 5, "sha1": "b"},
                    "natives-windows": {"artifact": "windows.jar", "size": 6, "sha1": "c"}
                }
            }
        }"#;
        let manifest = parse(text).unwrap();
        assert_eq!(manifest.schema, 1);
        let patch = &manifest.downloads.class_patches["2.9.1"];
        assert_eq!(patch.classes, ["A.class"]);
        assert_eq!(
            manifest.downloads.windows_helpers["x86"].artifact,
            "h86.dll"
        );
        assert_eq!(
            manifest.generated["2.9.1"].natives_windows.artifact,
            "windows.jar"
        );
    }
}
