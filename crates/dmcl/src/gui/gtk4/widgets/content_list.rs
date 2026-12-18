//! 内容列表：图标 + 标题（可带小字后缀）+ 单行描述 + 右侧徽章。
//!
//! 本地已装内容与在线搜索结果共用这套列表样式。条目本身只描述静态信息和图标；
//! 需要异步更新图标的页面通过 `SetIcon` 按行下标替换。

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use dmcl_mirror::Source;
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;
use tokio::sync::Semaphore;

use super::online_icon::{IconCache, OnlineIcon, decode_texture, load_icon};

/// 右侧徽章样式（本地内容页与在线下载页共用）。
pub(crate) const CSS: &str = "\
.dmcl-content-badge { padding: 1px 8px; border-radius: 9999px; \
background-color: color-mix(in srgb, currentColor 12%, transparent); font-size: 0.85em; }";

/// 图标预取范围：视口上下各多半屏，更远的等滚到附近再取。
const ICON_PREFETCH_SCREENS: f32 = 0.5;

/// 行右侧最多显示的徽章数；超出时用 `+N` 收尾，避免撑垮标题区域。
const MAX_BADGES: usize = 3;

/// 本地内容行的功能按钮动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ContentAction {
    /// 在文件名 / 目录名上添加或去掉 `.disabled`。
    ToggleDisabled,
    Upgrade,
}

/// 一条内容的展示字段。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContentListItem {
    pub title: String,
    /// 标题后的小字（本地内容显示版本号，在线结果显示类别）。
    pub title_suffix: Option<String>,
    pub description: String,
    /// 右侧徽章文案（如加载器名称），按传入顺序显示。
    pub badges: Vec<String>,
    /// 文件名带 `.disabled` 等停用状态，在徽章末尾额外显示「已禁用」。
    pub disabled: bool,
    /// 是否显示升级按钮；无法在线识别的内容不显示。
    pub can_upgrade: bool,
    pub tooltip: Option<String>,
    pub icon_name: &'static str,
    /// 在线图标地址；行进入视口附近后由列表后台下载并替换图标。
    pub icon_url: Option<String>,
}

/// 一条内容加上已经解码好的图标。
#[derive(Debug)]
pub(crate) struct ContentListEntry {
    pub item: ContentListItem,
    pub icon: Option<gdk::Texture>,
    /// 图标字节的摘要：纹理每次重建都会不同，用它判断内容是否变化。
    pub icon_digest: u64,
}

impl ContentListEntry {
    /// 从原始图标字节构造条目（解码应在后台线程完成）。
    pub(crate) fn from_icon_bytes(item: ContentListItem, bytes: Option<Vec<u8>>) -> Self {
        let (icon_digest, icon) = bytes.map(decode_texture).unwrap_or((0, None));
        Self {
            item,
            icon,
            icon_digest,
        }
    }
}

pub(crate) struct ContentListInit {
    /// 行是否可点击；本地已装内容列表为 false，在线结果列表为 true。
    pub(crate) activatable: bool,
    /// 是否显示本地内容的功能按钮（禁用/启用与升级），替代加载器徽章。
    pub(crate) actions: bool,
    /// 在线图标下载使用的源与全局共享缓存。
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    /// 同时下载图标的并发上限。
    pub(crate) concurrency: usize,
}

#[derive(Debug)]
pub(crate) enum ContentListMsg {
    SetItems(Vec<ContentListEntry>),
    AppendItems(Vec<ContentListEntry>),
    IconLoaded {
        generation: u64,
        index: usize,
        icon: gdk::Texture,
    },
    IconFailed {
        generation: u64,
        index: usize,
        url: String,
    },
    ViewportChanged,
    Activated(DynamicIndex),
    Action {
        index: DynamicIndex,
        action: ContentAction,
    },
    /// 把某行开关重置回服务端 / 磁盘状态。
    SetDisabled {
        index: usize,
        disabled: bool,
    },
    /// 按行同步升级按钮是否可用。
    SetUpgradeEnabled(Vec<bool>),
    /// 同步所有行开关是否可用。
    SetToggleEnabled(bool),
}

#[derive(Debug)]
pub(crate) enum ContentListOut {
    Activated(usize),
    Action { index: usize, action: ContentAction },
    NearEnd,
}

pub(crate) struct ContentList {
    rows: FactoryVecDeque<ContentListRow>,
    activatable: bool,
    actions: bool,
    source: Source,
    icons: IconCache,
    icon_semaphore: Arc<Semaphore>,
    generation: u64,
    /// 还没下载在线图标的行下标 → URL；进入视口后移出队列。
    pending_urls: Vec<Option<String>>,
    /// 下载失败的行；离开视口后再进入时允许重试一次。
    retry_blocked: HashSet<usize>,
    viewport_hooked: bool,
    viewport_queued: Rc<Cell<bool>>,
}

#[relm4::component(pub(crate))]
impl SimpleComponent for ContentList {
    type Init = ContentListInit;
    type Input = ContentListMsg;
    type Output = ContentListOut;

    view! {
        adw::PreferencesGroup {}
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let rows =
            FactoryVecDeque::builder()
                .launch(root.clone())
                .forward(sender.input_sender(), |out| match out {
                    ContentRowOut::Activated(index) => ContentListMsg::Activated(index),
                    ContentRowOut::Action { index, action } => {
                        ContentListMsg::Action { index, action }
                    }
                });
        let viewport_queued = Rc::new(Cell::new(false));
        let map_queued = Rc::clone(&viewport_queued);
        root.connect_map(move |_| {
            schedule_viewport(&sender, &map_queued);
        });
        let model = ContentList {
            rows,
            activatable: init.activatable,
            actions: init.actions,
            source: init.source,
            icons: init.icons,
            icon_semaphore: Arc::new(Semaphore::new(init.concurrency.max(1))),
            generation: 0,
            pending_urls: Vec::new(),
            retry_blocked: HashSet::new(),
            viewport_hooked: false,
            viewport_queued,
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            ContentListMsg::SetItems(entries) => {
                let unchanged = self.rows.len() == entries.len()
                    && self
                        .rows
                        .iter()
                        .zip(entries.iter())
                        .all(|(row, entry)| row.same_as(entry, self.activatable));
                if unchanged {
                    return;
                }
                self.generation += 1;
                self.retry_blocked.clear();
                self.pending_urls = entries
                    .iter()
                    .map(|entry| entry.item.icon_url.clone())
                    .collect();
                {
                    let mut guard = self.rows.guard();
                    guard.clear();
                    for entry in entries {
                        guard.push_back((entry, self.activatable, self.actions));
                    }
                }
                self.refresh_visible(&sender);
                schedule_viewport(&sender, &self.viewport_queued);
            }
            ContentListMsg::AppendItems(entries) => {
                if entries.is_empty() {
                    return;
                }
                self.pending_urls
                    .extend(entries.iter().map(|entry| entry.item.icon_url.clone()));
                {
                    let mut guard = self.rows.guard();
                    for entry in entries {
                        guard.push_back((entry, self.activatable, self.actions));
                    }
                }
                self.refresh_visible(&sender);
                schedule_viewport(&sender, &self.viewport_queued);
            }
            ContentListMsg::IconLoaded {
                generation,
                index,
                icon,
            } => {
                if generation == self.generation && index < self.rows.len() {
                    self.rows.send(index, ContentRowMsg::Icon { icon });
                }
            }
            ContentListMsg::IconFailed {
                generation,
                index,
                url,
            } => {
                if generation == self.generation && index < self.rows.len() {
                    self.pending_urls[index] = Some(url);
                    self.retry_blocked.insert(index);
                }
            }
            ContentListMsg::ViewportChanged => {
                self.hook_viewport(&sender);
                self.refresh_visible(&sender);
                self.check_near_end(&sender);
            }
            ContentListMsg::Activated(index) => {
                let _ = sender.output(ContentListOut::Activated(index.current_index()));
            }
            ContentListMsg::Action { index, action } => {
                let _ = sender.output(ContentListOut::Action {
                    index: index.current_index(),
                    action,
                });
            }
            ContentListMsg::SetDisabled { index, disabled } => {
                if index < self.rows.len() {
                    self.rows.send(index, ContentRowMsg::SetDisabled(disabled));
                }
            }
            ContentListMsg::SetUpgradeEnabled(enabled) => {
                for (index, enabled) in enabled.into_iter().enumerate() {
                    if index < self.rows.len() {
                        self.rows
                            .send(index, ContentRowMsg::SetUpgradeEnabled(enabled));
                    }
                }
            }
            ContentListMsg::SetToggleEnabled(enabled) => {
                for index in 0..self.rows.len() {
                    self.rows
                        .send(index, ContentRowMsg::SetToggleEnabled(enabled));
                }
            }
        }
    }
}

impl ContentList {
    fn scrolled(&self) -> Option<gtk::ScrolledWindow> {
        self.rows
            .widget()
            .ancestor(gtk::ScrolledWindow::static_type())
            .and_then(|widget| widget.downcast::<gtk::ScrolledWindow>().ok())
    }

    fn hook_viewport(&mut self, sender: &ComponentSender<Self>) {
        if self.viewport_hooked {
            return;
        }
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let adjustment = scrolled.vadjustment();
        let value_sender = sender.clone();
        let value_queued = Rc::clone(&self.viewport_queued);
        adjustment.connect_value_changed(move |_| {
            schedule_viewport(&value_sender, &value_queued);
        });
        let changed_sender = sender.clone();
        let changed_queued = Rc::clone(&self.viewport_queued);
        adjustment.connect_changed(move |_| {
            schedule_viewport(&changed_sender, &changed_queued);
        });
        self.viewport_hooked = true;
    }

    fn refresh_visible(&mut self, sender: &ComponentSender<Self>) {
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let page_size = scrolled.vadjustment().page_size() as f32;
        if page_size <= 0.0 {
            return;
        }
        let margin = page_size * ICON_PREFETCH_SCREENS;
        let Some(list_box) = find_list_box(self.rows.widget().upcast_ref::<gtk::Widget>()) else {
            return;
        };
        let count = self.rows.len();
        if count == 0 {
            return;
        }

        // 行按纵向排列；二分跳过视口上方的行，避免无限列表滚动时遍历全部行。
        let mut start = 0usize;
        let mut can_binary_search = true;
        let mut lo = 0usize;
        let mut hi = count;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            let bounds = list_box
                .row_at_index(mid as i32)
                .and_then(|row| row.compute_bounds(&scrolled));
            match bounds {
                Some(bounds) if bounds.y() + bounds.height() <= -margin => lo = mid + 1,
                Some(_) => hi = mid,
                None => {
                    can_binary_search = false;
                    break;
                }
            }
        }
        if can_binary_search {
            start = lo;
        }

        self.retry_blocked.retain(|&index| {
            list_box
                .row_at_index(index as i32)
                .and_then(|row| row.compute_bounds(&scrolled))
                .is_some_and(|bounds| {
                    bounds.y() < page_size + margin && bounds.y() + bounds.height() > -margin
                })
        });

        let mut index = start;
        while index < count {
            let Some(row) = list_box.row_at_index(index as i32) else {
                break;
            };
            let Some(bounds) = row.compute_bounds(&scrolled) else {
                index += 1;
                continue;
            };
            if bounds.y() >= page_size + margin {
                break;
            }
            if bounds.y() + bounds.height() > -margin
                && index < self.pending_urls.len()
                && !self.retry_blocked.contains(&index)
                && let Some(url) = self.pending_urls[index].take()
            {
                let generation = self.generation;
                let source = self.source.clone();
                let icons = Arc::clone(&self.icons);
                let semaphore = Arc::clone(&self.icon_semaphore);
                let sender = sender.clone();
                let failed_url = url.clone();
                relm4::spawn(async move {
                    let Ok(_permit) = semaphore.acquire_owned().await else {
                        return;
                    };
                    match load_icon(&source, &icons, &url).await {
                        Some(icon) => {
                            let _ = sender.input_sender().send(ContentListMsg::IconLoaded {
                                generation,
                                index,
                                icon,
                            });
                        }
                        None => {
                            let _ = sender.input_sender().send(ContentListMsg::IconFailed {
                                generation,
                                index,
                                url: failed_url,
                            });
                        }
                    }
                });
            }
            index += 1;
        }
    }

    fn check_near_end(&self, sender: &ComponentSender<Self>) {
        let Some(scrolled) = self.scrolled() else {
            return;
        };
        let adjustment = scrolled.vadjustment();
        let page_size = adjustment.page_size();
        if page_size > 0.0
            && !self.rows.is_empty()
            && adjustment.value() + page_size
                >= adjustment.upper() - page_size * f64::from(ICON_PREFETCH_SCREENS)
        {
            let _ = sender.output(ContentListOut::NearEnd);
        }
    }
}

fn schedule_viewport(sender: &ComponentSender<ContentList>, queued: &Rc<Cell<bool>>) {
    if queued.replace(true) {
        return;
    }
    let sender = sender.clone();
    let queued = Rc::clone(queued);
    glib::idle_add_local_once(move || {
        queued.set(false);
        let _ = sender.input_sender().send(ContentListMsg::ViewportChanged);
    });
}

fn find_list_box(widget: &gtk::Widget) -> Option<gtk::ListBox> {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        return Some(list.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_list_box(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

fn title_markup(title: &str, suffix: Option<&str>) -> String {
    let title = glib::markup_escape_text(title);
    match suffix {
        Some(suffix) => format!(
            "{title} <span size=\"small\" alpha=\"60%\">{}</span>",
            glib::markup_escape_text(suffix)
        ),
        None => title.into(),
    }
}

/// 描述固定占一行：合并换行和连续空白，没有描述时用不换行空格占位，保持行高一致。
fn single_line(description: &str) -> String {
    let text = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.is_empty() {
        "\u{a0}".to_string()
    } else {
        text
    }
}

fn visible_badges(badges: &[String]) -> Vec<String> {
    if badges.len() <= MAX_BADGES {
        return badges.to_vec();
    }
    let mut shown: Vec<String> = badges[..MAX_BADGES].to_vec();
    shown.push(format!("+{}", badges.len() - MAX_BADGES));
    shown
}

#[derive(Debug)]
enum ContentRowMsg {
    Icon { icon: gdk::Texture },
    ActiveChanged { index: DynamicIndex, active: bool },
    SetDisabled(bool),
    SetUpgradeEnabled(bool),
    SetToggleEnabled(bool),
}

#[derive(Debug)]
enum ContentRowOut {
    Activated(DynamicIndex),
    Action {
        index: DynamicIndex,
        action: ContentAction,
    },
}

struct ContentListRow {
    title: String,
    description: String,
    icon_view: OnlineIcon,
    /// 源条目的图标摘要；在线图标加载后不变，避免重扫时被误判为内容变化。
    source_icon_digest: u64,
    icon_url: Option<String>,
    badges: Vec<String>,
    disabled: bool,
    can_upgrade: bool,
    tooltip: Option<String>,
    icon_name: &'static str,
    activatable: bool,
    show_actions: bool,
    upgrade_enabled: bool,
    toggle_enabled: bool,
    badge_rows: FactoryVecDeque<ContentBadge>,
}

impl ContentListRow {
    fn same_as(&self, entry: &ContentListEntry, activatable: bool) -> bool {
        let item = &entry.item;
        self.title == title_markup(&item.title, item.title_suffix.as_deref())
            && self.description == glib::markup_escape_text(&single_line(&item.description))
            && self.badges == item.badges
            && self.disabled == item.disabled
            && self.can_upgrade == item.can_upgrade
            && self.tooltip == item.tooltip
            && self.icon_name == item.icon_name
            && self.source_icon_digest == entry.icon_digest
            && self.icon_url == item.icon_url
            && self.activatable == activatable
    }

    fn toggle_tooltip(&self) -> &'static str {
        if self.disabled { "启用" } else { "禁用" }
    }
}

struct ContentBadge {
    label: String,
}

#[relm4::factory]
impl FactoryComponent for ContentBadge {
    type Init = String;
    type Input = ();
    type Output = ();
    type CommandOutput = ();
    type ParentWidget = gtk::Box;
    type Index = DynamicIndex;

    view! {
        gtk::Label {
            set_label: &self.label,
            add_css_class: "dmcl-content-badge",
            set_valign: gtk::Align::Center,
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        Self { label: init }
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for ContentListRow {
    type Init = (ContentListEntry, bool, bool);
    type Input = ContentRowMsg;
    type Output = ContentRowOut;
    type CommandOutput = ();
    type ParentWidget = adw::PreferencesGroup;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            #[watch]
            set_activatable: self.activatable,
            #[watch]
            set_focusable: self.activatable,
            // 标题和描述在构造时已经转义，这里的标记只有额外的小字后缀。
            set_use_markup: true,
            #[watch]
            set_title: &self.title,
            set_title_lines: 1,
            #[watch]
            set_subtitle: &self.description,
            set_subtitle_lines: 1,
            #[watch]
            set_tooltip_text: self.tooltip.as_deref(),

            add_prefix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                icon_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Box {
                set_valign: gtk::Align::Center,

                #[local_ref]
                badges_widget -> gtk::Box {},
            },

            add_suffix = &gtk::Label {
                set_label: "已禁用",
                add_css_class: "dmcl-content-badge",
                add_css_class: "dim-label",
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: self.disabled,
            },

            add_suffix = &gtk::Button {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_icon_name: "software-update-available-symbolic",
                set_tooltip_text: Some("升级"),
                #[watch]
                set_visible: self.show_actions && self.can_upgrade,
                #[watch]
                set_sensitive: self.upgrade_enabled,
                connect_clicked[sender, index] => move |_| {
                    let _ = sender.output(ContentRowOut::Action {
                        index: index.clone(),
                        action: ContentAction::Upgrade,
                    });
                },
            },

            #[name(toggle_switch)]
            add_suffix = &gtk::Switch {
                set_valign: gtk::Align::Center,
                #[watch]
                set_visible: self.show_actions,
                #[watch]
                set_active: !self.disabled,
                #[watch]
                set_sensitive: self.toggle_enabled,
                #[watch]
                set_tooltip_text: Some(self.toggle_tooltip()),
            },

            connect_activated[sender, index] => move |_| {
                let _ = sender.output(ContentRowOut::Activated(index.clone()));
            },
        }
    }

    fn init_model(
        (entry, activatable, show_actions): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let ContentListEntry {
            item,
            icon,
            icon_digest,
        } = entry;
        let icon_view = OnlineIcon::new(40, 40, item.icon_name, 28);
        icon_view.set_icon(icon.as_ref());
        let badges_widget = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        let mut badge_rows = FactoryVecDeque::builder().launch(badges_widget).detach();
        {
            let mut guard = badge_rows.guard();
            for badge in visible_badges(&item.badges) {
                guard.push_back(badge);
            }
        }
        Self {
            title: title_markup(&item.title, item.title_suffix.as_deref()),
            description: glib::markup_escape_text(&single_line(&item.description)).into(),
            icon_view,
            source_icon_digest: icon_digest,
            icon_url: item.icon_url,
            badges: item.badges,
            disabled: item.disabled,
            can_upgrade: item.can_upgrade,
            tooltip: item.tooltip,
            icon_name: item.icon_name,
            activatable,
            show_actions,
            upgrade_enabled: true,
            toggle_enabled: true,
            badge_rows,
        }
    }

    fn init_widgets(
        &mut self,
        index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let icon_widget = self.icon_view.widget().clone();
        let badges_widget = self.badge_rows.widget();
        let widgets = view_output!();
        let switch_index = index.clone();
        widgets.toggle_switch.connect_active_notify(move |switch| {
            let _ = sender.input_sender().send(ContentRowMsg::ActiveChanged {
                index: switch_index.clone(),
                active: switch.is_active(),
            });
        });
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            ContentRowMsg::Icon { icon } => {
                self.icon_view.set_icon(Some(&icon));
            }
            ContentRowMsg::ActiveChanged { index, active } => {
                let disabled = !active;
                if disabled != self.disabled {
                    self.disabled = disabled;
                    let _ = sender.output(ContentRowOut::Action {
                        index,
                        action: ContentAction::ToggleDisabled,
                    });
                }
            }
            ContentRowMsg::SetDisabled(disabled) => {
                self.disabled = disabled;
            }
            ContentRowMsg::SetUpgradeEnabled(enabled) => {
                self.upgrade_enabled = enabled;
            }
            ContentRowMsg::SetToggleEnabled(enabled) => {
                self.toggle_enabled = enabled;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visible_badges_caps_overflow_with_a_count() {
        let badges: Vec<String> = ["Fabric", "Quilt", "Forge", "NeoForge", "LiteLoader", "Rift"]
            .into_iter()
            .map(str::to_string)
            .collect();
        assert_eq!(visible_badges(&badges), ["Fabric", "Quilt", "Forge", "+3"]);
        assert_eq!(visible_badges(&badges[..3]), badges[..3]);
    }

    #[test]
    fn title_and_description_escape_plain_text() {
        assert_eq!(
            title_markup("A&B", Some("1<2")),
            "A&amp;B <span size=\"small\" alpha=\"60%\">1&lt;2</span>"
        );
        assert_eq!(title_markup("Plain", None), "Plain");
        assert_eq!(
            glib::markup_escape_text(&single_line("第一行\n第二行  第三行")).as_str(),
            "第一行 第二行 第三行"
        );
        assert_eq!(single_line("普通描述"), "普通描述");
        assert_eq!(single_line(" \n\t"), "\u{a0}");
    }
}
