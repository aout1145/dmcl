//! Java 可执行文件名，以及「可执行文件 ↔ 所在目录」的换算。

use std::path::{Path, PathBuf};

/// 实际执行 Java 时使用的文件名。
///
/// Windows 用 `javaw.exe`：`java.exe` 是控制台子系统程序，从没有控制台的窗口程序
/// spawn 时 Windows 会新建一个控制台窗口；`javaw.exe` 不会，而且输出仍能被管道 /
/// 文件重定向捕获。其它平台没有这个区别，就是 `java`。
pub const JAVA_EXECUTABLE: &str = if cfg!(windows) { "javaw.exe" } else { "java" };

/// `dir` 目录下的 Java 可执行文件。
pub fn executable(dir: &Path) -> PathBuf {
    dir.join(JAVA_EXECUTABLE)
}

/// Java 可执行文件所在的目录：文件取父目录，目录原样返回。
pub fn java_dir(path: &Path) -> PathBuf {
    if path.is_file() {
        path.parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    }
}

/// 用户 / 扫描 / 安装给出的可执行文件；Windows 上把 `java.exe` 换成同目录的
/// `javaw.exe`（它存在时）。
pub(crate) fn preferred_executable(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if path
            .file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("java.exe"))
        {
            let javaw = path.with_file_name(JAVA_EXECUTABLE);
            if javaw.is_file() {
                return javaw;
            }
        }
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dmcl-java-dir-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_directory_is_kept_as_is() {
        let dir = temp_dir("keep");

        assert_eq!(java_dir(&dir), dir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_maps_to_its_parent_even_with_another_name() {
        let dir = temp_dir("file");
        let file = dir.join("custom-launcher");
        std::fs::write(&file, b"x").unwrap();

        assert_eq!(java_dir(&file), dir);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
