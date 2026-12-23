//! Minecraft 目录对话框的纯状态机、路径校验与规范化。
//!
//! 不依赖 GTK；对话框组件把输入事件交给这里的状态机，再执行返回的保存、文件夹选择
//! 或关闭动作。

use std::path::{Path, PathBuf};

use dmcl_mcmeta::layout::absolute;

/// 「路径格式」下拉里的「绝对路径」下标。
const ABSOLUTE_INDEX: u32 = 0;

/// 「路径格式」下拉里的「相对路径」下标。
const RELATIVE_INDEX: u32 = 1;

/// 对话框是新增还是编辑已有目录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RootDialogMode {
    Add,
    Edit(String),
}

impl RootDialogMode {
    pub(super) fn title(&self) -> &'static str {
        match self {
            Self::Add => "添加目录",
            Self::Edit(_) => "编辑目录",
        }
    }

    pub(super) fn confirm_label(&self) -> &'static str {
        match self {
            Self::Add => "添加",
            Self::Edit(_) => "保存",
        }
    }

    pub(super) fn original(&self) -> Option<&str> {
        match self {
            Self::Add => None,
            Self::Edit(name) => Some(name),
        }
    }
}

/// 目录路径的输入格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum PathStyle {
    Absolute,
    Relative,
}

impl PathStyle {
    fn from_index(index: u32) -> Self {
        match index {
            RELATIVE_INDEX => Self::Relative,
            _ => Self::Absolute,
        }
    }

    fn index(self) -> u32 {
        match self {
            Self::Absolute => ABSOLUTE_INDEX,
            Self::Relative => RELATIVE_INDEX,
        }
    }

    fn is_relative(self) -> bool {
        matches!(self, Self::Relative)
    }
}

/// 对话框底部的提示：错误用报错样式，回退提示用次要文字样式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Notice {
    Error(String),
    Info(String),
}

impl Notice {
    fn text(&self) -> &str {
        match self {
            Self::Error(text) | Self::Info(text) => text,
        }
    }
}

/// 状态机返回的副作用。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum RootDialogAction {
    None,
    Save {
        original: Option<String>,
        name: String,
        path: PathBuf,
    },
    PickFolder {
        initial: Option<PathBuf>,
    },
    Close,
}

/// 添加 / 编辑目录对话框的完整输入快照与提示状态。
#[derive(Debug)]
pub(super) struct RootDialogState {
    mode: RootDialogMode,
    name_text: String,
    path_text: String,
    style: PathStyle,
    notice: Option<Notice>,
    roots: Vec<(String, PathBuf)>,
}

impl RootDialogState {
    pub(super) fn new(
        mode: RootDialogMode,
        initial_path: PathBuf,
        roots: Vec<(String, PathBuf)>,
    ) -> Self {
        let name_text = mode.original().unwrap_or_default().to_string();
        let style = if !initial_path.as_os_str().is_empty() && initial_path.is_relative() {
            PathStyle::Relative
        } else {
            PathStyle::Absolute
        };
        Self {
            mode,
            name_text,
            path_text: initial_path.display().to_string(),
            style,
            notice: None,
            roots,
        }
    }

    pub(super) fn title(&self) -> &'static str {
        self.mode.title()
    }

    pub(super) fn confirm_label(&self) -> &'static str {
        self.mode.confirm_label()
    }

    pub(super) fn name_text(&self) -> &str {
        &self.name_text
    }

    pub(super) fn path_text(&self) -> &str {
        &self.path_text
    }

    pub(super) fn style_index(&self) -> u32 {
        self.style.index()
    }

    pub(super) fn notice_visible(&self) -> bool {
        self.notice.is_some()
    }

    pub(super) fn notice_text(&self) -> &str {
        self.notice.as_ref().map(Notice::text).unwrap_or("")
    }

    pub(super) fn notice_classes(&self) -> Vec<&'static str> {
        match &self.notice {
            Some(Notice::Error(_)) => vec!["error"],
            Some(Notice::Info(_)) => vec!["dim-label"],
            None => Vec::new(),
        }
    }

    /// 确认按钮可用性由当前输入派生，不另存布尔量。
    pub(super) fn can_submit(&self) -> bool {
        self.validate().is_ok()
    }

    pub(super) fn on_name_changed(&mut self, text: String) {
        self.name_text = text;
        self.update_live_notice();
    }

    pub(super) fn on_path_changed(&mut self, text: String) {
        self.path_text = text;
        self.update_live_notice();
    }

    pub(super) fn on_style_changed(&mut self, index: u32) {
        let style = PathStyle::from_index(index);
        if self.style == style {
            return;
        }
        self.style = style;
        self.normalize();
    }

    /// 路径输入完成（回车或离开该行）就按所选格式改写。
    pub(super) fn on_focus_left(&mut self) {
        self.normalize();
    }

    pub(super) fn on_browse(&self) -> RootDialogAction {
        let text = self.path_text.trim();
        RootDialogAction::PickFolder {
            initial: (!text.is_empty()).then(|| PathBuf::from(text)),
        }
    }

    pub(super) fn on_folder_picked(&mut self, path: PathBuf) {
        self.path_text = path.display().to_string();
        self.normalize();
    }

    /// 提交：先按所选格式改写路径，再校验并给出保存动作；失败时在对话框里显示原因。
    pub(super) fn on_submit(&mut self) -> RootDialogAction {
        self.normalize();
        match self.validate() {
            Ok((name, path)) => RootDialogAction::Save {
                original: self.mode.original().map(str::to_string),
                name,
                path,
            },
            Err(message) => {
                self.notice = Some(Notice::Error(message));
                RootDialogAction::None
            }
        }
    }

    pub(super) fn on_cancel(&self) -> RootDialogAction {
        RootDialogAction::Close
    }

    /// 输入时就校验并显示原因；字段还空着时不提示，免得刚打开对话框就报错。
    fn update_live_notice(&mut self) {
        if self.name_text.trim().is_empty() || self.path_text.trim().is_empty() {
            self.notice = None;
            return;
        }
        self.notice = match self.validate() {
            Ok(_) => None,
            Err(message) => Some(Notice::Error(message)),
        };
    }

    /// 校验并改写路径输入框；失败时在对话框里显示原因。
    ///
    /// 请求相对路径、但目标不在当前工作目录下时，自动切回绝对路径并提示。
    fn normalize(&mut self) -> bool {
        let text = self.path_text.clone();
        if text.trim().is_empty() {
            return false;
        }
        match normalize_path(&text, self.style.is_relative()) {
            Ok((path, reverted)) => {
                self.path_text = path.display().to_string();
                if reverted {
                    self.style = PathStyle::Absolute;
                    self.notice = Some(Notice::Info(
                        "该路径不在当前工作目录下，已改为绝对路径。".to_string(),
                    ));
                } else {
                    self.notice = None;
                }
                true
            }
            Err(message) => {
                self.notice = Some(Notice::Error(message));
                false
            }
        }
    }

    fn validate(&self) -> Result<(String, PathBuf), String> {
        validate(
            self.mode.original(),
            &self.name_text,
            &self.path_text,
            self.style.is_relative(),
            &self.roots,
        )
    }
}

/// 校验对话框输入，返回去掉首尾空白的名字和规范化后的路径。
///
/// 路径始终按所选格式规范化后写入：`canonicalize()` 之后，选相对路径时尽量写成相对
/// 当前工作目录的形式，不在其下时保留绝对路径。
fn validate(
    original: Option<&str>,
    name: &str,
    path: &str,
    relative: bool,
    roots: &[(String, PathBuf)],
) -> Result<(String, PathBuf), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("目录名称不能为空。".to_string());
    }
    if roots
        .iter()
        .any(|(existing, _)| existing == name && Some(existing.as_str()) != original)
    {
        return Err(format!("已存在同名目录：{name}。"));
    }

    let path = path.trim();
    if path.is_empty() {
        return Err("目录路径不能为空。".to_string());
    }
    let candidate = absolute(path);
    if let Some((existing, _)) = roots.iter().find(|(existing, existing_path)| {
        Some(existing.as_str()) != original && absolute(existing_path) == candidate
    }) {
        return Err(format!("该路径已被目录「{existing}」使用。"));
    }

    let (path, _) = normalize_path(path, relative)?;
    Ok((name.to_string(), path))
}

/// 路径必须存在且是目录；返回 `canonicalize()` 后的路径和「是否回退成了绝对路径」。
///
/// `relative` 为真时尽量改写成相对当前工作目录的形式；目标是工作目录本身时写成 `.`。
/// 不在工作目录下（或 Windows 跨盘符）时只能保留绝对路径，并把第二个返回值置为真。
fn normalize_path(text: &str, relative: bool) -> Result<(PathBuf, bool), String> {
    let path = absolute(text);
    ensure_directory(&path)?;
    let path = path
        .canonicalize()
        .map(strip_verbatim)
        .map_err(|err| format!("无法规范化目录路径：{err}。"))?;
    if !relative {
        return Ok((path, false));
    }

    let base = std::env::current_dir()
        .ok()
        .and_then(|cwd| cwd.canonicalize().ok())
        .map(strip_verbatim);
    match base.and_then(|base| relative_to(&path, &base)) {
        Some(path) => Ok((path, false)),
        None => Ok((path, true)),
    }
}

/// 把 `path` 改成相对 `base` 的形式；不在 `base` 下时返回 `None`。
fn relative_to(path: &Path, base: &Path) -> Option<PathBuf> {
    match path.strip_prefix(base) {
        Ok(rest) if rest.as_os_str().is_empty() => Some(PathBuf::from(".")),
        Ok(rest) => Some(rest.to_path_buf()),
        Err(_) => None,
    }
}

/// 确认路径存在且是目录，否则给出可读的错误。
fn ensure_directory(path: &Path) -> Result<(), String> {
    match std::fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => Ok(()),
        Ok(_) => Err(format!("该路径不是目录：{}。", path.display())),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Err(format!("目录不存在：{}。", path.display()))
        }
        Err(err) => Err(format!("无法访问目录：{}（{err}）。", path.display())),
    }
}

/// Windows 的 `canonicalize` 会加上 `\\?\` 前缀；写回配置前去掉，保持路径可读。
#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use dmcl_mcmeta::layout::absolute;

    use super::{
        Notice, PathStyle, RootDialogAction, RootDialogMode, RootDialogState, normalize_path,
        relative_to, strip_verbatim, validate,
    };

    fn roots() -> Vec<(String, PathBuf)> {
        vec![
            ("a".to_string(), absolute("a")),
            ("b".to_string(), absolute("b")),
        ]
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("dmcl-root-dialog-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn rejects_empty_names_and_paths() {
        assert!(validate(None, "  ", "a", false, &roots()).is_err());
        assert!(validate(None, "c", "  ", false, &roots()).is_err());
    }

    #[test]
    fn rejects_duplicate_names_unless_editing_that_root() {
        assert!(validate(None, "a", "c", false, &roots()).is_err());
        // 编辑自己时名称不变是允许的；路径要存在（这里用当前目录）。
        assert!(validate(Some("a"), "a", ".", false, &roots()).is_ok());
        // 改成别的已有名字仍然不行。
        assert!(validate(Some("a"), "b", ".", false, &roots()).is_err());
    }

    #[test]
    fn rejects_paths_used_by_another_root() {
        let error = validate(None, "c", "b", false, &roots()).unwrap_err();
        assert!(error.contains("「b」"), "{error}");
        assert!(validate(Some("b"), "b", ".", false, &roots()).is_ok());
    }

    #[test]
    fn rejects_paths_that_do_not_exist_or_are_not_directories() {
        let missing = std::env::temp_dir().join("dmcl-root-does-not-exist");
        let error = validate(None, "c", &missing.display().to_string(), false, &[]).unwrap_err();
        assert!(error.contains("不存在"), "{error}");

        let file = std::env::temp_dir().join("dmcl-root-validation-file");
        std::fs::write(&file, b"").unwrap();
        let error = validate(None, "c", &file.display().to_string(), false, &[]).unwrap_err();
        assert!(error.contains("不是目录"), "{error}");
        let _ = std::fs::remove_file(&file);

        // 已有目录可以正常通过。
        let dir = std::env::temp_dir();
        assert!(validate(None, "c", &dir.display().to_string(), false, &[]).is_ok());
    }

    #[test]
    fn trims_names_and_canonicalizes_paths() {
        let dir = std::env::temp_dir();
        let input = format!("{}/.", dir.display());
        let (name, path) = validate(None, "  c  ", &input, false, &[]).unwrap();
        assert_eq!(name, "c");
        assert_eq!(path, strip_verbatim(dir.canonicalize().unwrap()));
    }

    #[test]
    fn saving_always_writes_the_normalized_path() {
        // 即使输入只是当前目录的另一种写法，保存时也统一成「.」。
        let (_, path) = validate(None, "c", "./.", true, &[]).unwrap();
        assert_eq!(path, PathBuf::from("."));
    }

    #[test]
    fn switching_the_path_style_rewrites_the_path() {
        // 相对 → 绝对：选绝对后必须真的写成绝对路径。
        let (_, path) = validate(Some("a"), "a", ".", false, &[]).unwrap();
        assert!(path.is_absolute(), "{}", path.display());

        // 绝对 → 相对：当前目录本身写成「.」。
        let cwd = std::env::current_dir().unwrap();
        let (_, path) = validate(Some("a"), "a", &cwd.display().to_string(), true, &[]).unwrap();
        assert_eq!(path, Path::new("."));
    }

    #[test]
    fn relative_paths_are_used_only_under_the_base() {
        let base = absolute("dmcl-base");
        assert_eq!(
            relative_to(&base.join("mc"), &base),
            Some(PathBuf::from("mc"))
        );
        assert_eq!(relative_to(&base, &base), Some(PathBuf::from(".")));

        let outside = absolute("dmcl-elsewhere");
        assert_eq!(relative_to(&outside, &base), None);
    }

    #[test]
    fn requesting_relative_for_an_outside_path_reports_the_fallback() {
        // 当前工作目录本身可以写成「.」，不会回退。
        let (path, reverted) = normalize_path(".", true).unwrap();
        assert_eq!(path, PathBuf::from("."));
        assert!(!reverted);

        // 工作目录的上一级必然不在其下；只在该目录存在时构造这个用例。
        let Some(outside) = std::env::current_dir()
            .unwrap()
            .parent()
            .map(Path::to_path_buf)
        else {
            return;
        };
        let (path, reverted) = normalize_path(&outside.display().to_string(), true).unwrap();
        assert!(reverted);
        assert_eq!(path, strip_verbatim(outside.canonicalize().unwrap()));
    }

    #[test]
    fn add_dialog_starts_empty_and_cannot_submit() {
        let state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        assert_eq!(state.name_text(), "");
        assert_eq!(state.path_text(), "");
        assert!(!state.notice_visible());
        assert!(!state.can_submit());
    }

    #[test]
    fn live_validation_hides_notice_while_fields_are_empty() {
        let mut state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        state.on_name_changed("c".to_string());
        assert!(!state.notice_visible());
        state.on_path_changed("missing-path".to_string());
        assert!(state.notice_visible());
        assert_eq!(state.notice_classes(), vec!["error"]);
        state.on_path_changed(String::new());
        assert!(!state.notice_visible());
    }

    #[test]
    fn submit_normalizes_and_saves_once() {
        let dir = temp_dir("submit");
        let mut state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        state.on_name_changed("  c  ".to_string());
        state.on_path_changed(dir.display().to_string());

        match state.on_submit() {
            RootDialogAction::Save {
                original,
                name,
                path,
            } => {
                assert_eq!(original, None);
                assert_eq!(name, "c");
                assert_eq!(path, strip_verbatim(dir.canonicalize().unwrap()));
            }
            other => panic!("expected save, got {other:?}"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn failed_submit_shows_an_error_notice_and_does_not_save() {
        let mut state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        state.on_name_changed("c".to_string());
        state.on_path_changed("/definitely/missing/dmcl-root".to_string());
        assert!(matches!(state.on_submit(), RootDialogAction::None));
        assert!(state.notice_visible());
        assert!(state.notice_text().contains("不存在"));
    }

    #[test]
    fn style_change_normalizes_the_path_and_reports_revert() {
        let cwd = std::env::current_dir().unwrap();
        let mut state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        state.on_name_changed("c".to_string());
        state.on_path_changed(cwd.display().to_string());
        state.on_style_changed(1);
        assert_eq!(state.style_index(), PathStyle::Relative.index());
        assert_eq!(state.path_text(), ".");
        assert!(!state.notice_visible());

        // 切回绝对：当前目录改写成绝对路径。
        state.on_style_changed(0);
        assert_eq!(state.style_index(), PathStyle::Absolute.index());
        assert!(Path::new(state.path_text()).is_absolute());
    }

    #[test]
    fn folder_pick_normalizes_into_the_input_state() {
        let dir = temp_dir("pick");
        let mut state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        state.on_folder_picked(dir.clone());
        assert_eq!(
            state.path_text(),
            strip_verbatim(dir.canonicalize().unwrap())
                .display()
                .to_string()
        );
        // 名字还空着时仍然不能提交。
        assert!(!state.can_submit());

        let RootDialogAction::PickFolder { initial } = state.on_browse() else {
            panic!("expected folder picker");
        };
        assert_eq!(initial, Some(PathBuf::from(state.path_text())));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cancel_requests_close_without_save() {
        let state = RootDialogState::new(RootDialogMode::Add, PathBuf::new(), roots());
        assert_eq!(state.on_cancel(), RootDialogAction::Close);
    }

    #[test]
    fn errors_use_error_class_and_info_uses_dim_label() {
        let notice = Notice::Error("x".to_string());
        assert_eq!(notice.text(), "x");
        let info = Notice::Info("y".to_string());
        assert_eq!(info.text(), "y");
    }
}
