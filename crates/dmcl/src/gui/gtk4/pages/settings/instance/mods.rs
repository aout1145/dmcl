//! 实例设置页的「模组管理」分类：只读列出游戏目录里的模组。
//!
//! 扫描交给 `dmcl-content`，一个 jar 一行；多加载器 jar 的元数据合并到同一行。
//! 游戏目录按实例生效的版本隔离设置计算，`mods/` 用 notify 监听，增删文件后自动重扫。
//! 分类显示时才扫描；jar 解析和图标解码都在后台线程进行，避免阻塞主线程。

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::time::Duration;

use dmcl_content::{ModKind, ScannedMod};
use dmcl_mcmeta::layout::version_dir;
use notify::event::{EventKind, ModifyKind};
use notify::{Event, RecursiveMode, Watcher};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use crate::gui::gtk4::app::{config_store, ConfigRef};

/// 模组加载器徽章。
pub(crate) const CSS: &str = "\
.dmcl-mod-badge { padding: 1px 8px; border-radius: 9999px; \
background-color: color-mix(in srgb, currentColor 12%, transparent); font-size: 0.85em; }";

/// `mods/` 的事件通常一串到达，合并成一次重新扫描。
const RELOAD_DELAY: Duration = Duration::from_millis(200);

pub(crate) struct ModsInit {
    pub root_path: PathBuf,
    pub name: String,
}

/// 「模组管理」分类收到的消息。
#[derive(Debug)]
pub(crate) enum ModsMsg {
    /// 页面变为可见：重新计算游戏目录并扫描。
    Shown,
    /// 页面隐藏；期间不扫描。
    Hidden,
    /// 用系统文件管理器打开模组目录。
    OpenFolder,
    /// 重新计算游戏目录并扫描。
    Reload,
    /// 后台扫描完成；`generation` 用于丢弃旧请求的结果。
    Loaded {
        generation: u64,
        result: Result<Vec<ModRowInit>, String>,
    },
    /// 实例改名了，游戏目录可能跟着变。
    Renamed(String),
}

pub(crate) struct ModsPage {
    config: ConfigRef,
    root_path: PathBuf,
    name: String,
    /// 当前生效的游戏目录：版本隔离开启时是实例目录，否则是 root。
    game_dir: PathBuf,
    mods: FactoryVecDeque<ModRow>,
    /// 页面当前是否显示；隐藏时忽略后台触发的重扫。
    visible: bool,
    /// 首次扫描还没完成；列表为空时用它显示载入状态。
    loading: bool,
    error: Option<String>,
    generation: u64,
    watch_task: Option<TaskGuard>,
}

/// 组件里的后台任务；drop 时主动中止。
struct TaskGuard(relm4::JoinHandle<()>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ModsPage {
    type Init = ModsInit;
    type Input = ModsMsg;
    type Output = ();

    view! {
        gtk::Stack {
            set_vexpand: true,

            add_named[Some("list")] = &adw::PreferencesPage {
                #[local_ref]
                mods_group -> adw::PreferencesGroup {},
            },

            add_named[Some("loading")] = &gtk::Box {
                set_orientation: gtk::Orientation::Horizontal,
                set_spacing: 8,
                set_halign: gtk::Align::Center,
                set_valign: gtk::Align::Center,

                adw::Spinner {
                    set_valign: gtk::Align::Center,
                },

                gtk::Label {
                    add_css_class: "dim-label",
                    set_label: "正在读取模组…",
                },
            },

            add_named[Some("empty")] = &adw::StatusPage {
                #[watch]
                set_icon_name: Some(model.empty_icon()),
                #[watch]
                set_title: model.empty_title(),
                #[watch]
                set_description: Some(model.empty_description()),
            },

            #[watch]
            set_visible_child_name: if model.loading && model.mods.is_empty() {
                "loading"
            } else if model.mods.is_empty() {
                "empty"
            } else {
                "list"
            },
        }
    }

    fn init(
        init: Self::Init,
        root_widget: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let config = config_store::store().config();
        let game_dir = effective_game_dir(&config, &init.root_path, &init.name);

        let open_folder = gtk::Button::builder()
            .icon_name("folder-open-symbolic")
            .tooltip_text("打开文件夹")
            .valign(gtk::Align::Center)
            .build();
        open_folder.add_css_class("flat");
        open_folder.connect_clicked({
            let sender = sender.clone();
            move |_| sender.input(ModsMsg::OpenFolder)
        });

        let group = adw::PreferencesGroup::builder()
            .title("已安装的模组")
            .header_suffix(&open_folder)
            .build();
        let mods = FactoryVecDeque::builder().launch(group).detach();

        let mut model = Self {
            config,
            root_path: init.root_path,
            name: init.name,
            game_dir,
            mods,
            visible: false,
            loading: true,
            error: None,
            generation: 0,
            watch_task: None,
        };
        let mods_group = model.mods.widget();
        let widgets = view_output!();

        // 分类被切走时不扫描；切回来时重新计算目录并扫描。
        root_widget.connect_map({
            let sender = sender.clone();
            move |_| sender.input(ModsMsg::Shown)
        });
        root_widget.connect_unmap({
            let sender = sender.clone();
            move |_| sender.input(ModsMsg::Hidden)
        });

        model.restart_watch(sender);

        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ModsMsg::Shown => {
                self.visible = true;
                self.reload(&sender);
            }
            ModsMsg::Hidden => self.visible = false,
            ModsMsg::OpenFolder => self.open_folder(),
            ModsMsg::Reload => {
                if self.visible {
                    self.reload(&sender);
                }
            }
            ModsMsg::Loaded { generation, result } => {
                if generation != self.generation {
                    return;
                }
                self.loading = false;
                match result {
                    Ok(rows) => {
                        self.error = None;
                        if self.mods.len() == rows.len()
                            && self
                                .mods
                                .iter()
                                .zip(&rows)
                                .all(|(row, row_init)| row.same_as(row_init))
                        {
                            return;
                        }
                        let mut guard = self.mods.guard();
                        guard.clear();
                        for row in rows {
                            guard.push_back(row);
                        }
                    }
                    // StatusPage 的描述按 Pango 标记解析，错误里的路径可能含 `&`。
                    Err(err) => self.error = Some(glib::markup_escape_text(&err).to_string()),
                }
            }
            ModsMsg::Renamed(name) => {
                self.name = name;
                if self.visible {
                    self.reload(&sender);
                }
            }
        }
    }
}

impl ModsPage {
    /// 重算游戏目录并扫描；目录变了就换监听目标。
    fn reload(&mut self, sender: &ComponentSender<Self>) {
        let game_dir = effective_game_dir(&self.config, &self.root_path, &self.name);
        if game_dir != self.game_dir {
            self.game_dir = game_dir;
            self.restart_watch(sender.clone());
        }

        self.generation += 1;
        self.loading = true;
        self.error = None;
        let generation = self.generation;
        let game_dir = self.game_dir.clone();
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = match dmcl_content::scan(&game_dir).await {
                Ok(scanned) => {
                    let entries = scanned.into_iter().map(ModEntry::from_scanned).collect();
                    // 图标解码可能很重，放在阻塞线程池里做，避免卡住主线程。
                    relm4::spawn_blocking(move || decode_rows(entries))
                        .await
                        .map_err(|err| format!("图标解码任务崩溃：{err}"))
                }
                Err(err) => Err(format!("{err:#}")),
            };
            let _ = sender
                .input_sender()
                .send(ModsMsg::Loaded { generation, result });
        });
    }

    fn restart_watch(&mut self, sender: ComponentSender<Self>) {
        self.watch_task = Some(TaskGuard(relm4::spawn(watch_mods(
            self.game_dir.join("mods"),
            sender,
        ))));
    }

    /// 用系统文件管理器打开 `mods/`；目录不存在时退到游戏目录。
    fn open_folder(&self) {
        let game_dir = effective_game_dir(&self.config, &self.root_path, &self.name);
        let mods_dir = game_dir.join("mods");
        let target = if mods_dir.is_dir() {
            mods_dir
        } else {
            game_dir
        };
        let launcher = gtk::FileLauncher::new(Some(&gtk::gio::File::for_path(target)));
        launcher.launch(
            relm4::main_adw_application().active_window().as_ref(),
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    }

    fn empty_icon(&self) -> &'static str {
        if self.error.is_some() {
            "dialog-warning-symbolic"
        } else {
            "application-x-addon-symbolic"
        }
    }

    fn empty_title(&self) -> &'static str {
        if self.error.is_some() {
            "无法读取模组目录"
        } else {
            "没有安装模组"
        }
    }

    fn empty_description(&self) -> &str {
        match &self.error {
            Some(err) => err,
            None => "把模组文件放进 mods 目录后会自动显示在这里。",
        }
    }
}

/// 实例生效的游戏目录，和启动流程使用同一套版本隔离规则。
fn effective_game_dir(config: &ConfigRef, root: &Path, name: &str) -> PathBuf {
    let isolated = config
        .read()
        .load_instance_sync(root, name)
        .launch
        .version_isolation;
    if isolated {
        version_dir(root, name)
    } else {
        root.to_path_buf()
    }
}

/// 一个模组文件整理后的展示信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ModEntry {
    title: String,
    description: String,
    icon: Option<Vec<u8>>,
    kinds: Vec<ModKind>,
    /// 文件名：模组名可能重复，用 tooltip 区分同名的 jar。
    tooltip: String,
}

impl ModEntry {
    fn from_scanned((path, metas): ScannedMod) -> Self {
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut kinds = Vec::new();
        for meta in &metas {
            if !kinds.contains(&meta.kind) {
                kinds.push(meta.kind);
            }
        }
        kinds.sort();

        let title = metas
            .iter()
            .map(|meta| meta.name.trim())
            .find(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| strip_mod_suffix(&file_name).to_string());
        let description = metas
            .iter()
            .filter_map(|meta| meta.description.as_deref())
            .map(str::trim)
            .find(|description| !description.is_empty())
            .map(str::to_string)
            .unwrap_or_default();
        let icon = metas.iter().find_map(|meta| meta.icon.clone());

        Self {
            title,
            description,
            icon,
            kinds,
            tooltip: file_name,
        }
    }
}

/// `foo.jar.disabled` → `foo`。
fn strip_mod_suffix(file_name: &str) -> &str {
    let name = file_name.strip_suffix(".disabled").unwrap_or(file_name);
    name.strip_suffix(".jar").unwrap_or(name)
}

/// 描述固定占一行：合并换行和连续空白，没有描述时用不换行空格占位，
/// 让所有行高度一致；超长部分由 `subtitle_lines(1)` 截断并加省略号。
fn single_line(description: &str) -> String {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "\u{a0}".to_string()
    } else {
        text
    }
}

/// 工厂的初始化参数：展示字段和后台解码好的图标。
#[derive(Debug)]
pub(crate) struct ModRowInit {
    title: String,
    description: String,
    icon: Option<gdk::Texture>,
    /// 图标字节的摘要：纹理每次重扫都会新建，用它判断内容有没有变化。
    icon_digest: u64,
    kinds: Vec<ModKind>,
    tooltip: String,
}

impl ModRowInit {
    fn from_entry(entry: ModEntry) -> Self {
        let ModEntry {
            title,
            description,
            icon,
            kinds,
            tooltip,
        } = entry;
        let icon_digest = icon.as_deref().map(hash_icon).unwrap_or(0);
        let icon =
            icon.and_then(|bytes| gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok());

        Self {
            title,
            description: single_line(&description),
            icon,
            icon_digest,
            kinds,
            tooltip,
        }
    }
}

fn hash_icon(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// 在后台线程解码图标；文件少时顺序处理，否则分片并行并保持原顺序。
fn decode_rows(entries: Vec<ModEntry>) -> Vec<ModRowInit> {
    const PARALLEL_THRESHOLD: usize = 8;

    let workers = std::thread::available_parallelism()
        .map(|count| count.get())
        .unwrap_or(1)
        .min(entries.len());
    if workers <= 1 || entries.len() < PARALLEL_THRESHOLD {
        return entries.into_iter().map(ModRowInit::from_entry).collect();
    }

    let chunk_size = entries.len().div_ceil(workers);
    let mut entries = entries.into_iter();
    std::thread::scope(|scope| {
        let mut handles: Vec<std::thread::ScopedJoinHandle<'_, Vec<ModRowInit>>> = Vec::new();
        loop {
            let chunk: Vec<ModEntry> = entries.by_ref().take(chunk_size).collect();
            if chunk.is_empty() {
                break;
            }
            handles
                .push(scope.spawn(move || chunk.into_iter().map(ModRowInit::from_entry).collect()));
        }
        handles
            .into_iter()
            .flat_map(|handle| handle.join().expect("模组图标解码线程崩溃"))
            .collect()
    })
}

/// 列表里的一行：图标、名称、描述与加载器徽章。
pub(crate) struct ModRow {
    title: String,
    description: String,
    icon: Option<gdk::Texture>,
    icon_digest: u64,
    kinds: Vec<ModKind>,
    tooltip: String,
}

impl ModRow {
    /// 和一次新扫描的结果是否完全一致；纹理不比，改用图标摘要。
    fn same_as(&self, init: &ModRowInit) -> bool {
        self.title == init.title
            && self.description == init.description
            && self.kinds == init.kinds
            && self.tooltip == init.tooltip
            && self.icon_digest == init.icon_digest
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for ModRow {
    type Init = ModRowInit;
    type Input = ();
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            set_activatable: false,
            set_focusable: false,
            // 模组名和描述是纯文本，常见 `&`、`<` 不能当 Pango 标记解析。
            set_use_markup: false,
            set_title: &self.title,
            set_subtitle: &self.description,
            set_subtitle_lines: 1,
            set_tooltip_text: Some(&self.tooltip),

            add_prefix = &gtk::Box {
                set_size_request: (40, 40),
                set_valign: gtk::Align::Center,

                adw::Clamp {
                    set_maximum_size: 40,
                    set_tightening_threshold: 40,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    set_visible: self.icon.is_some(),

                    gtk::Picture {
                        set_content_fit: gtk::ContentFit::Contain,
                        set_can_shrink: true,
                        set_paintable: self.icon.as_ref(),
                    },
                },

                gtk::Image {
                    set_icon_name: Some("application-x-addon-symbolic"),
                    set_pixel_size: 28,
                    // 与真实图标占同样的 40px 槽位，图标在槽位里居中。
                    set_size_request: (40, -1),
                    add_css_class: "dim-label",
                    set_visible: self.icon.is_none(),
                },
            },

            add_suffix = &gtk::Label {
                set_label: "Fabric",
                add_css_class: "dmcl-mod-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModKind::Fabric),
            },

            add_suffix = &gtk::Label {
                set_label: "Quilt",
                add_css_class: "dmcl-mod-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModKind::Quilt),
            },

            add_suffix = &gtk::Label {
                set_label: "Forge",
                add_css_class: "dmcl-mod-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModKind::Forge),
            },

            add_suffix = &gtk::Label {
                set_label: "NeoForge",
                add_css_class: "dmcl-mod-badge",
                set_valign: gtk::Align::Center,
                set_visible: self.kinds.contains(&ModKind::NeoForge),
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let ModRowInit {
            title,
            description,
            icon,
            icon_digest,
            kinds,
            tooltip,
        } = init;
        Self {
            title,
            description,
            icon,
            icon_digest,
            kinds,
            tooltip,
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        _sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let widgets = view_output!();
        widgets
    }
}

/// 监听 `mods/`；目录还不存在时监听最近的存在祖先，等它出现后再换过去。
async fn watch_mods(mods_dir: PathBuf, sender: ComponentSender<ModsPage>) {
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Event>();
    let mut watcher = match notify::recommended_watcher(move |event: notify::Result<Event>| {
        if let Ok(event) = event {
            let _ = tx.send(event);
        }
    }) {
        Ok(watcher) => watcher,
        Err(_) => return,
    };
    let mut watched: Option<PathBuf> = None;

    loop {
        let target = watch_target(&mods_dir);
        if target != watched {
            if let Some(old) = watched.take() {
                let _ = watcher.unwatch(&old);
            }
            match target {
                Some(path) => match watcher.watch(&path, RecursiveMode::NonRecursive) {
                    Ok(()) => watched = Some(path),
                    Err(_) => return,
                },
                None => return,
            }
        }

        let Some(event) = rx.recv().await else {
            break;
        };
        if !event_changes_mods(&event, &mods_dir) {
            continue;
        }

        // 连续写入时不断推迟截止时间，等事件静默后再扫一次，避免边写边扫。
        let mut deadline = tokio::time::Instant::now() + RELOAD_DELAY;
        loop {
            tokio::select! {
                event = rx.recv() => {
                    let Some(event) = event else {
                        return;
                    };
                    if event_changes_mods(&event, &mods_dir) {
                        deadline = tokio::time::Instant::now() + RELOAD_DELAY;
                    }
                }
                _ = tokio::time::sleep_until(deadline) => break,
            }
        }
        if sender.input_sender().send(ModsMsg::Reload).is_err() {
            break;
        }
    }
}

/// 优先监听 `mods/` 本身；不存在时监听最近的存在祖先。
fn watch_target(mods_dir: &Path) -> Option<PathBuf> {
    if mods_dir.exists() {
        return Some(mods_dir.to_path_buf());
    }
    let mut current = mods_dir;
    while !current.exists() {
        current = current.parent()?;
    }
    Some(current.to_path_buf())
}

/// 只关心 `mods/` 本身及其直接子项里的模组文件：jar 增删、重命名或整体重写。
/// 下载过程中的 `.part` 等临时文件不会触发重扫。
fn event_changes_mods(event: &Event, mods_dir: &Path) -> bool {
    let touches_mod = event.paths.iter().any(|path| {
        path == mods_dir
            || (path.parent() == Some(mods_dir)
                && path
                    .file_name()
                    .is_some_and(|name| is_mod_file_name(&name.to_string_lossy())))
    });
    if !touches_mod {
        return false;
    }
    matches!(
        event.kind,
        EventKind::Any
            | EventKind::Other
            | EventKind::Create(_)
            | EventKind::Remove(_)
            | EventKind::Modify(
                ModifyKind::Any | ModifyKind::Name(_) | ModifyKind::Data(_) | ModifyKind::Other
            )
    )
}

/// 与 `dmcl-content` 的扫描规则一致。
fn is_mod_file_name(name: &str) -> bool {
    name.strip_suffix(".disabled")
        .unwrap_or(name)
        .ends_with(".jar")
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::ModMeta;

    fn meta(kind: ModKind, name: &str, description: Option<&str>) -> ModMeta {
        ModMeta {
            kind,
            id: name.to_lowercase(),
            name: name.to_string(),
            version: None,
            icon: None,
            description: description.map(str::to_string),
            authors: Vec::new(),
            license: None,
            homepage: None,
            environment: dmcl_content::Environment::Both,
            loader_range: None,
            minecraft_range: None,
            dependencies: Vec::new(),
            conflicts: Vec::new(),
        }
    }

    #[test]
    fn multi_loader_metadata_merges_into_one_row() {
        let entry = ModEntry::from_scanned((
            PathBuf::from("/mods/example.jar"),
            vec![
                meta(ModKind::Fabric, "Example", None),
                meta(ModKind::Quilt, "Example", Some("一个示例模组")),
            ],
        ));

        assert_eq!(entry.title, "Example");
        assert_eq!(entry.description, "一个示例模组");
        assert_eq!(entry.kinds, vec![ModKind::Fabric, ModKind::Quilt]);
        assert_eq!(entry.tooltip, "example.jar");
    }

    #[test]
    fn unreadable_jar_falls_back_to_the_file_name() {
        let entry =
            ModEntry::from_scanned((PathBuf::from("/mods/broken.jar.disabled"), Vec::new()));

        assert_eq!(entry.title, "broken");
        assert_eq!(entry.description, "");
        assert!(entry.kinds.is_empty());
        assert_eq!(entry.tooltip, "broken.jar.disabled");
    }

    #[test]
    fn missing_description_stays_empty() {
        let entry = ModEntry::from_scanned((
            PathBuf::from("/mods/quiet.jar"),
            vec![meta(ModKind::Forge, "Quiet", Some("  "))],
        ));

        assert_eq!(entry.description, "");
    }

    #[test]
    fn description_is_collapsed_to_one_line() {
        assert_eq!(
            single_line("第一行\n第二行  第三行"),
            "第一行 第二行 第三行"
        );
        assert_eq!(single_line("普通描述"), "普通描述");
        // 空描述用不换行空格占位，保持行高一致。
        assert_eq!(single_line(" \n\t"), "\u{a0}");
    }

    #[test]
    fn watcher_only_cares_about_mods_entries() {
        use notify::event::CreateKind;
        use notify::EventKind;

        let mods = Path::new("/game/mods");
        let created = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/example.jar"));
        let nested = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/extra/example.jar"));
        let accessed = Event::new(EventKind::Access(notify::event::AccessKind::Read))
            .add_path(PathBuf::from("/game/mods/example.jar"));
        let unrelated = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/logs/latest.log"));
        let partial = Event::new(EventKind::Create(CreateKind::File))
            .add_path(PathBuf::from("/game/mods/example.jar.part"));
        let mods_dir =
            Event::new(EventKind::Create(CreateKind::Folder)).add_path(PathBuf::from("/game/mods"));

        assert!(event_changes_mods(&created, mods));
        assert!(event_changes_mods(&mods_dir, mods));
        assert!(!event_changes_mods(&nested, mods));
        assert!(!event_changes_mods(&accessed, mods));
        assert!(!event_changes_mods(&unrelated, mods));
        assert!(!event_changes_mods(&partial, mods));
    }
}
