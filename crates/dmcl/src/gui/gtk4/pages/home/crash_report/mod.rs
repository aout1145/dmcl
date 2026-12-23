//! 异常退出的崩溃日志分析、导出与对话框。
//!
//! 日志来源是启动器捕获的会话日志（见 `dmcl_launch::ProcessOptions::log_path`）。
//! 导出的 zip 以它为 `output.log`，并附带 Minecraft 自己的 `latest.log`、崩溃报告和
//! 启动器 / 系统信息。这里只放纯数据与磁盘逻辑；界面在 [`dialog`]。

mod dialog;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use zip::write::SimpleFileOptions;

use dmcl_crash_analysis::{Exit, Finding};
use dmcl_launch::PreparedLaunch;

pub(crate) use dialog::{CrashReportDialog, CrashReportInit, CrashReportOut};

/// 最多附带几份 Minecraft 崩溃报告。
const MAX_CRASH_REPORTS: usize = 5;

/// 一次异常退出的现场。
#[derive(Debug, Clone)]
pub(crate) struct CrashReport {
    pub instance: String,
    /// 原始退出方式：`launch.txt` 与分析结论都用它。
    pub exit: Exit,
    pub launch: Arc<PreparedLaunch>,
    /// 会话日志文件；没有重定向或创建失败时为 `None`。
    pub log_path: Option<PathBuf>,
}

/// 读取会话日志，并把它末尾指出的崩溃报告一起交给分析。
fn analyze_log(
    log_path: Option<&Path>,
    game_dir: &Path,
    exit: &Exit,
) -> (Option<String>, Vec<Finding>) {
    let Some(text) = read_log(log_path) else {
        return (None, Vec::new());
    };
    let mut input = text.clone();
    if let Some(report) = crash_report_text(&text, game_dir) {
        input.push('\n');
        input.push_str(&report);
    }
    (Some(text), dmcl_crash_analysis::analyze(&input, exit))
}

/// 日志末尾标记的崩溃报告；相对路径按游戏目录解析。
fn crash_report_text(log: &str, game_dir: &Path) -> Option<String> {
    let path = Path::new(dmcl_crash_analysis::crash_report_path(log)?);
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        game_dir.join(path)
    };
    read_text(&path)
}

/// 读取完整日志；文件不存在、不可读或为空时返回 `None`。
fn read_log(path: Option<&Path>) -> Option<String> {
    read_text(path?)
}

fn read_text(path: &Path) -> Option<String> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// 日志行的语义级别；只用于显示着色，默认级别不建标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LogLevel {
    Error,
    Warning,
    Muted,
}

/// 判断日志行属于哪种级别。
///
/// 兼容 Minecraft 常见的 `[main/ERROR]`、`[Render thread/WARN]`、`[ERROR]` 等格式，
/// 以及 Java 异常堆栈的开头行。
pub(super) fn classify_log_line(line: &str) -> Option<LogLevel> {
    let line = line.trim_start();
    if line.starts_with("WARNING:")
        || line.starts_with("WARN:")
        || line.starts_with("ERROR:")
        || line.starts_with("FATAL:")
    {
        return Some(
            if line.starts_with("WARNING:") || line.starts_with("WARN:") {
                LogLevel::Warning
            } else {
                LogLevel::Error
            },
        );
    }
    for (token, level) in [
        ("/FATAL]", LogLevel::Error),
        ("[FATAL]", LogLevel::Error),
        ("/ERROR]", LogLevel::Error),
        ("[ERROR]", LogLevel::Error),
        ("/WARN]", LogLevel::Warning),
        ("[WARN]", LogLevel::Warning),
        ("/DEBUG]", LogLevel::Muted),
        ("[DEBUG]", LogLevel::Muted),
        ("/TRACE]", LogLevel::Muted),
        ("[TRACE]", LogLevel::Muted),
    ] {
        if line.contains(token) {
            return Some(level);
        }
    }
    if line.contains("Minecraft Crash Report")
        || line.contains("Exception")
        || line.contains("Error:")
        || line.starts_with("Caused by:")
        || line.starts_with("Suppressed:")
        || line.starts_with("Exception in thread")
        || line.starts_with("at ")
        || line.starts_with("... ")
        || line.starts_with("java.")
    {
        return Some(LogLevel::Error);
    }
    None
}

/// 生成崩溃日志 zip；失败时删掉未完成的文件。
fn write_zip(report: &CrashReport, destination: &Path) -> Result<()> {
    write_zip_files(report, destination).inspect_err(|_| {
        let _ = std::fs::remove_file(destination);
    })
}

fn write_zip_files(report: &CrashReport, destination: &Path) -> Result<()> {
    let file = std::fs::File::create(destination)
        .with_context(|| format!("无法创建 {}", destination.display()))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    zip.start_file("launch.txt", options)?;
    zip.write_all(launch_text(report).as_bytes())?;

    zip.start_file("system.txt", options)?;
    zip.write_all(system_text(report).as_bytes())?;

    if let Some(path) = &report.log_path {
        add_file(&mut zip, "output.log", path, options)?;
    }

    let launch = &report.launch;
    let latest = launch.game_dir.join("logs").join("latest.log");
    add_file(&mut zip, "latest.log", &latest, options)?;

    let version_json = dmcl_mcmeta::layout::version_json_path(
        &launch.resolved.reference.root,
        &launch.resolved.reference.name,
    );
    add_file(&mut zip, "version.json", &version_json, options)?;

    for (name, path) in recent_crash_reports(&launch.game_dir.join("crash-reports")) {
        add_file(&mut zip, &format!("crash-reports/{name}"), &path, options)?;
    }

    zip.finish()?;
    Ok(())
}

/// 把文件原样加进 zip；文件不存在或不可读时跳过，不让导出失败。
fn add_file(
    zip: &mut zip::ZipWriter<std::fs::File>,
    name: &str,
    path: &Path,
    options: SimpleFileOptions,
) -> Result<()> {
    let Ok(bytes) = std::fs::read(path) else {
        return Ok(());
    };
    zip.start_file(name, options)?;
    zip.write_all(&bytes)?;
    Ok(())
}

/// `crash-reports/` 下最新的几份 `crash-*.txt`。
fn recent_crash_reports(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut reports: Vec<(SystemTime, String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?.to_string();
            if !(name.starts_with("crash-") && name.ends_with(".txt") && path.is_file()) {
                return None;
            }
            let modified = entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .unwrap_or(UNIX_EPOCH);
            Some((modified, name, path))
        })
        .collect();
    reports.sort_by(|left, right| right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1)));
    reports
        .into_iter()
        .take(MAX_CRASH_REPORTS)
        .map(|(_, name, path)| (name, path))
        .collect()
}

fn launch_text(report: &CrashReport) -> String {
    let launch = &report.launch;
    let mut text = format!(
        "实例: {}\n退出状态: {}\n版本目录: {}\n游戏目录: {}\nJava: {}（{}，{}）\nDacite: {}\n系统: {} / {}\n\n启动参数:\n",
        report.instance,
        report.exit,
        launch.resolved.reference.dir().display(),
        launch.game_dir.display(),
        launch.java.path.display(),
        launch.java.major,
        launch.java.arch.name(),
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    );
    for arg in &launch.args {
        text.push_str(arg);
        text.push('\n');
    }
    text
}

fn system_text(report: &CrashReport) -> String {
    let java = &report.launch.java;
    format!(
        "Dacite: {}\nOS: {}\nArch: {}\nJava: {}\nJava 版本: {}\nJava 架构: {}\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
        java.path.display(),
        java.major,
        java.arch.name(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_game::{ResolvedVersion, VersionRef};
    use dmcl_java::JavaOption;
    use dmcl_mcmeta::os::Arch;
    use dmcl_mcmeta::vanilla::VersionJson;
    use std::io::Read;

    fn temp_dir(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("dacite-crash-{label}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample_report(root: &Path) -> CrashReport {
        let reference = VersionRef::new(root, "1.0");
        let launch = PreparedLaunch {
            resolved: ResolvedVersion {
                reference: reference.clone(),
                json: VersionJson::default(),
                history: None,
                history_error: None,
            },
            game_dir: reference.dir(),
            args: vec![
                "--username".to_string(),
                "player".to_string(),
                "--accessToken".to_string(),
                "secret-token".to_string(),
            ],
            java: JavaOption {
                path: PathBuf::from("/usr/bin/java"),
                major: 17,
                arch: Arch::X86_64,
            },
        };
        CrashReport {
            instance: "1.0".to_string(),
            exit: Exit::Code(1),
            launch: Arc::new(launch),
            log_path: None,
        }
    }

    #[test]
    fn log_levels_are_classified_from_common_line_formats() {
        assert_eq!(
            classify_log_line("[12:00:00] [main/ERROR]: boom"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            classify_log_line("[12:00:00] [Render thread/WARN]: slow"),
            Some(LogLevel::Warning)
        );
        assert_eq!(
            classify_log_line("[12:00:00] [main/DEBUG]: detail"),
            Some(LogLevel::Muted)
        );
        assert_eq!(classify_log_line("[12:00:00] [main/INFO]: started"), None);
        assert_eq!(
            classify_log_line("WARNING: coremods are present:"),
            Some(LogLevel::Warning)
        );
        assert_eq!(
            classify_log_line("net.minecraftforge.fml.common.LoaderException: boom"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            classify_log_line("[12:00:00] [main/INFO]: ---- Minecraft Crash Report ----"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            classify_log_line("\tat com.example.Main.main(Main.java:1)"),
            Some(LogLevel::Error)
        );
        assert_eq!(
            classify_log_line("Caused by: java.lang.RuntimeException"),
            Some(LogLevel::Error)
        );
    }

    #[test]
    fn read_log_returns_the_whole_file_and_handles_missing_or_empty_files() {
        let dir = temp_dir("read-log");

        assert_eq!(read_log(None), None);
        assert_eq!(read_log(Some(&dir.join("missing.log"))), None);

        let empty = dir.join("empty.log");
        std::fs::write(&empty, b"").unwrap();
        assert_eq!(read_log(Some(&empty)), None);

        let full = dir.join("full.log");
        std::fs::write(&full, b"first\n\xff\nlast\n").unwrap();
        let text = read_log(Some(&full)).unwrap();
        assert!(text.starts_with("first\n"));
        assert!(text.contains('\u{fffd}'));
        assert!(text.ends_with("last\n"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_contains_the_logs_and_launcher_information() {
        let dir = temp_dir("zip");
        let root = dir.join("mc");
        let mut report = sample_report(&root);

        let game_dir = report.launch.game_dir.clone();
        std::fs::create_dir_all(game_dir.join("logs")).unwrap();
        std::fs::create_dir_all(game_dir.join("crash-reports")).unwrap();
        std::fs::write(game_dir.join("logs/latest.log"), "[latest]").unwrap();
        std::fs::write(
            game_dir.join("crash-reports/crash-2026-01-01_00.00.00-client.txt"),
            "boom",
        )
        .unwrap();
        std::fs::write(
            dmcl_mcmeta::layout::version_json_path(&root, "1.0"),
            r#"{"id":"1.0"}"#,
        )
        .unwrap();

        let log = dir.join("output.log");
        std::fs::write(&log, "session output\n").unwrap();
        report.log_path = Some(log);

        let destination = dir.join("export.zip");
        write_zip(&report, &destination).unwrap();

        let file = std::fs::File::open(&destination).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        for expected in [
            "launch.txt",
            "system.txt",
            "output.log",
            "latest.log",
            "version.json",
            "crash-reports/crash-2026-01-01_00.00.00-client.txt",
        ] {
            assert!(names.iter().any(|name| name == expected), "{expected}");
        }
        assert!(!names.iter().any(|name| name == "instance/dmcl.json"));

        let mut output = String::new();
        archive
            .by_name("output.log")
            .unwrap()
            .read_to_string(&mut output)
            .unwrap();
        assert_eq!(output, "session output\n");

        let mut launch = String::new();
        archive
            .by_name("launch.txt")
            .unwrap()
            .read_to_string(&mut launch)
            .unwrap();
        assert!(launch.contains("secret-token"), "{launch}");
        assert!(launch.contains("player"), "{launch}");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_optional_files_do_not_fail_the_export() {
        let dir = temp_dir("zip-missing");
        let root = dir.join("mc");
        let report = sample_report(&root);
        let destination = dir.join("export.zip");

        write_zip(&report, &destination).unwrap();

        let file = std::fs::File::open(&destination).unwrap();
        let mut archive = zip::ZipArchive::new(file).unwrap();
        let names: Vec<String> = (0..archive.len())
            .map(|index| archive.by_index(index).unwrap().name().unwrap().to_string())
            .collect();
        assert!(names.iter().any(|name| name == "launch.txt"));
        assert!(names.iter().any(|name| name == "system.txt"));
        assert!(!names.iter().any(|name| name == "output.log"));

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_the_newest_five_crash_reports_are_kept() {
        let dir = temp_dir("crash-reports");
        for index in 0..7 {
            std::fs::write(
                dir.join(format!("crash-{index:02}-client.txt")),
                format!("report {index}"),
            )
            .unwrap();
        }
        std::fs::write(dir.join("not-a-crash.txt"), "ignore").unwrap();

        let reports = recent_crash_reports(&dir);
        assert_eq!(reports.len(), MAX_CRASH_REPORTS);
        assert!(reports.iter().all(|(name, _)| name.starts_with("crash-")));

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
