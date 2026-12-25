//! Java 添加 / 编辑对话框的纯状态机与校验。
//!
//! 这里不依赖 GTK，只描述输入、探测阶段和需要执行的副作用；界面层把事件喂进来，
//! 再按返回的动作启动命令、发出保存输出或关闭对话框。

use std::path::{Path, PathBuf};

use dmcl_java::JavaDetails;
use dmcl_mcmeta::layout::absolute;
use dmcl_mcmeta::os::Arch;

use crate::config::{JavaInstallation, normalize_java_path, same_java_path};

/// 路径已经被列表里的另一个 Java 占用时的提示。
pub(super) const DUPLICATE_PATH: &str = "该路径已经被列表中的另一个 Java 使用。";

/// 对话框是新增还是编辑已有条目。
#[derive(Debug)]
pub(super) enum JavaDialogMode {
    Add,
    Edit(PathBuf),
}

impl JavaDialogMode {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Add => "添加 Java",
            Self::Edit(_) => "编辑 Java",
        }
    }

    pub(super) fn confirm_label(&self) -> &'static str {
        match self {
            Self::Add => "添加",
            Self::Edit(_) => "保存",
        }
    }

    pub(super) fn original(&self) -> Option<&Path> {
        match self {
            Self::Add => None,
            Self::Edit(path) => Some(path),
        }
    }
}

/// 已探测到的 Java。
#[derive(Debug)]
pub(super) struct Detected {
    pub(super) path: PathBuf,
    pub(super) major: u32,
    pub(super) arch: Arch,
    /// 本次对话框探测到的完整信息；编辑时可能只有缓存的大版本与架构。
    pub(super) details: Option<JavaDetails>,
}

/// 对话框的探测阶段；互斥状态放在一个 enum 里。
#[derive(Debug)]
pub(super) enum DialogPhase {
    /// 还没有对应当前路径的探测结果，也没有在探测。
    Idle,
    /// 正在探测指定路径。
    Probing {
        generation: u64,
        path: PathBuf,
        save_when_done: bool,
    },
    /// 当前路径已有可用的探测结果。
    Ready(Detected),
}

/// 状态机对外返回的副作用。
#[derive(Debug)]
pub(super) enum JavaDialogAction {
    None,
    StartProbe {
        generation: u64,
        path: PathBuf,
    },
    Save {
        original: Option<PathBuf>,
        java: JavaInstallation,
        details: Option<JavaDetails>,
    },
    OpenFilePicker {
        initial_folder: Option<PathBuf>,
    },
    Close,
}

/// 添加 / 编辑对话框的完整输入快照与阶段状态。
#[derive(Debug)]
pub(super) struct JavaDialogState {
    mode: JavaDialogMode,
    path_text: String,
    phase: DialogPhase,
    /// 每次路径变化或发起新探测都加一，用来丢弃过时的探测结果。
    generation: u64,
    /// 当前显式错误提示；探测中与已就绪的提示由展示层从阶段派生。
    error: Option<String>,
    /// 当前 Java 列表快照，供对话框校验重复路径。
    javas: Vec<JavaInstallation>,
}

impl JavaDialogState {
    pub(super) fn new(
        mode: JavaDialogMode,
        java: Option<JavaInstallation>,
        details: Option<JavaDetails>,
        javas: Vec<JavaInstallation>,
    ) -> Self {
        let (path_text, detected) = match java {
            Some(java) => {
                let path = absolute(dmcl_java::executable(&java.path));
                (
                    path.display().to_string(),
                    Some(Detected {
                        path,
                        major: java.major,
                        arch: java.arch,
                        details,
                    }),
                )
            }
            None => (String::new(), None),
        };
        let phase = match detected {
            Some(detected) => DialogPhase::Ready(detected),
            None => DialogPhase::Idle,
        };
        Self {
            mode,
            path_text,
            phase,
            generation: 0,
            error: None,
            javas,
        }
    }

    pub(super) fn title(&self) -> &'static str {
        self.mode.title()
    }

    pub(super) fn confirm_label(&self) -> &'static str {
        self.mode.confirm_label()
    }

    pub(super) fn path_text(&self) -> &str {
        &self.path_text
    }

    /// 显式错误提示；UI 样式和正常状态提示由展示层决定。
    pub(super) fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    pub(super) fn phase(&self) -> &DialogPhase {
        &self.phase
    }

    /// 确认按钮可用性由当前输入与探测结果派生，不另存布尔量。
    pub(super) fn can_submit(&self) -> bool {
        self.validate().is_ok()
    }

    /// 文件选择器打开时定位到的目录。
    pub(super) fn initial_folder(&self) -> Option<PathBuf> {
        let current = entry_path(&self.path_text);
        if current.is_dir() {
            Some(current)
        } else {
            current.parent().map(Path::to_path_buf)
        }
    }

    /// 输入框文本变了：作废旧结果并立即对半截路径做一次探测。
    pub(super) fn on_path_changed(&mut self, text: String) -> JavaDialogAction {
        self.replace_path(text)
    }

    /// 文件选择器选了一个可执行文件：回填并探测，不自动保存。
    pub(super) fn on_path_picked(&mut self, path: String) -> JavaDialogAction {
        self.replace_path(path)
    }

    /// 焦点离开输入框：还没跟踪当前路径时才探测。
    pub(super) fn on_focus_left(&mut self) -> JavaDialogAction {
        if self.tracks_current_path() {
            JavaDialogAction::None
        } else {
            self.start_probe(false)
        }
    }

    /// 提交：正在探测就记下探测完成后自动保存；已有结果就直接校验保存。
    pub(super) fn on_submit(&mut self) -> JavaDialogAction {
        let current = entry_path(&self.path_text);
        if let DialogPhase::Probing {
            path: in_flight,
            save_when_done,
            ..
        } = &mut self.phase
            && same_probe_path(in_flight, &current)
        {
            *save_when_done = true;
            return JavaDialogAction::None;
        }

        if !self.tracks_current_path() {
            return self.start_probe(true);
        }

        match self.validate() {
            Ok(java) => {
                let details = self.detected_details();
                JavaDialogAction::Save {
                    original: self.mode.original().map(Path::to_path_buf),
                    java,
                    details,
                }
            }
            Err(message) => {
                self.error = Some(message);
                JavaDialogAction::None
            }
        }
    }

    /// 打开文件选择器；初始目录由当前输入派生。
    pub(super) fn on_browse(&self) -> JavaDialogAction {
        JavaDialogAction::OpenFilePicker {
            initial_folder: self.initial_folder(),
        }
    }

    /// 后台探测结束；过期的 generation 直接忽略。
    pub(super) fn on_probe_finished(
        &mut self,
        generation: u64,
        result: Result<JavaDetails, String>,
    ) -> JavaDialogAction {
        let save_when_done = match &self.phase {
            DialogPhase::Probing {
                generation: expected,
                save_when_done,
                ..
            } if *expected == generation => *save_when_done,
            _ => return JavaDialogAction::None,
        };

        match result {
            Ok(details) if details.is_usable() => {
                let option = &details.option;
                let detected = Detected {
                    path: option.path.clone(),
                    major: option.major,
                    arch: option.arch,
                    details: Some(details.clone()),
                };
                self.phase = DialogPhase::Ready(detected);
                self.error = None;
                if save_when_done {
                    self.on_submit()
                } else {
                    JavaDialogAction::None
                }
            }
            Ok(_) => self.fail_probe("无法确定该 Java 的版本。".to_string()),
            Err(err) => self.fail_probe(format!("无法检测该 Java：{err}")),
        }
    }

    fn replace_path(&mut self, text: String) -> JavaDialogAction {
        self.path_text = text;
        self.invalidate(None);
        self.start_probe(false)
    }

    /// 清空探测结果并作废处理中的探测。
    fn invalidate(&mut self, error: Option<String>) {
        self.phase = DialogPhase::Idle;
        self.generation += 1;
        self.error = error;
    }

    fn fail_probe(&mut self, message: String) -> JavaDialogAction {
        self.invalidate(Some(message));
        JavaDialogAction::None
    }

    /// 当前路径是否已经探测过、或正在探测。
    fn tracks_current_path(&self) -> bool {
        let path = entry_path(&self.path_text);
        match &self.phase {
            DialogPhase::Idle => false,
            DialogPhase::Ready(detected) => same_probe_path(&detected.path, &path),
            DialogPhase::Probing {
                path: in_flight, ..
            } => same_probe_path(in_flight, &path),
        }
    }

    fn detected_details(&self) -> Option<JavaDetails> {
        match &self.phase {
            DialogPhase::Ready(detected) => detected.details.clone(),
            DialogPhase::Idle | DialogPhase::Probing { .. } => None,
        }
    }

    fn detected(&self) -> Option<&Detected> {
        match &self.phase {
            DialogPhase::Ready(detected) => Some(detected),
            DialogPhase::Idle | DialogPhase::Probing { .. } => None,
        }
    }

    fn validate(&self) -> Result<JavaInstallation, String> {
        validate_input(
            self.mode.original(),
            &self.path_text,
            self.detected(),
            &self.javas,
        )
    }

    /// 探测可执行文件；成功后写入状态，并可选地在探测完成后保存。
    fn start_probe(&mut self, save_when_done: bool) -> JavaDialogAction {
        let text = self.path_text.trim();
        if text.is_empty() {
            self.invalidate(None);
            return JavaDialogAction::None;
        }
        let path = entry_path(text);

        if duplicate_java(&self.javas, self.mode.original(), &path) {
            return self.fail_probe(DUPLICATE_PATH.to_string());
        }

        if let DialogPhase::Probing {
            path: in_flight,
            save_when_done: pending,
            ..
        } = &mut self.phase
            && same_probe_path(in_flight, &path)
        {
            *pending |= save_when_done;
            return JavaDialogAction::None;
        }

        if let Some(message) = path_error(&path) {
            return self.fail_probe(message);
        }

        self.generation += 1;
        let generation = self.generation;
        self.phase = DialogPhase::Probing {
            generation,
            path: path.clone(),
            save_when_done,
        };
        self.error = None;
        JavaDialogAction::StartProbe { generation, path }
    }
}

/// 配置里存的是绝对路径；这里只做清理，不解析符号链接。
fn entry_path(text: &str) -> PathBuf {
    absolute(text.trim())
}

/// 同一目录下的 java / javaw 等可执行文件视为同一个探测目标。
fn same_probe_path(left: &Path, right: &Path) -> bool {
    same_java_path(&dmcl_java::java_dir(left), &dmcl_java::java_dir(right))
}

fn path_error(path: &Path) -> Option<String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_file() => None,
        Ok(_) => Some(format!("该路径不是文件：{}。", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Some(format!("Java 可执行文件不存在：{}。", path.display()))
        }
        Err(err) => Some(format!(
            "无法访问 Java 可执行文件：{}（{err}）。",
            path.display()
        )),
    }
}

/// 路径是否已经被列表里的另一个 Java 占用。
fn duplicate_java(javas: &[JavaInstallation], original: Option<&Path>, path: &Path) -> bool {
    let dir = dmcl_java::java_dir(path);
    javas.iter().any(|java| {
        let is_original = original.is_some_and(|original| same_java_path(&java.path, original));
        !is_original && same_java_path(&java.path, &dir)
    })
}

/// 校验对话框输入，返回探测到的 Java 条目。
fn validate_input(
    original: Option<&Path>,
    path_text: &str,
    detected: Option<&Detected>,
    javas: &[JavaInstallation],
) -> Result<JavaInstallation, String> {
    let path_text = path_text.trim();
    if path_text.is_empty() {
        return Err("Java 路径不能为空。".to_string());
    }
    let path = entry_path(path_text);
    if let Some(message) = path_error(&path) {
        return Err(message);
    }

    if duplicate_java(javas, original, &path) {
        return Err(DUPLICATE_PATH.to_string());
    }

    let Some(detected) = detected else {
        return Err("请先检测该 Java。".to_string());
    };
    if !same_probe_path(&detected.path, &path) {
        return Err("请先检测该 Java。".to_string());
    }
    let dir = normalize_java_path(&dmcl_java::java_dir(&path));

    Ok(JavaInstallation {
        path: dir,
        major: detected.major,
        arch: detected.arch,
    })
}
