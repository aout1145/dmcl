//! 内容列表行与徽章工厂组件。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::gdk;
use relm4::gtk::glib;
use relm4::prelude::*;

use super::{ContentAction, ContentListEntry};

/// 行右侧最多显示的徽章数；超出时用 `+N` 收尾，避免撑垮标题区域。
const MAX_BADGES: usize = 3;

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
#[derive(Debug)]
pub(super) enum ContentRowMsg {
    Icon { icon: gdk::Texture },
    ActiveChanged { index: DynamicIndex, active: bool },
    SetDisabled(bool),
    SetToggleEnabled(bool),
}

#[derive(Debug)]
pub(super) enum ContentRowOut {
    Activated(DynamicIndex),
    Action {
        index: DynamicIndex,
        action: ContentAction,
    },
}

pub(super) struct ContentRowInit {
    pub(super) entry: ContentListEntry,
    pub(super) activatable: bool,
    pub(super) show_toggle: bool,
    pub(super) toggle_enabled: bool,
}

pub(super) struct ContentListRow {
    title: String,
    description: String,
    icon: Option<gdk::Texture>,
    /// 源条目的图标摘要；在线图标加载后不变，避免重扫时被误判为内容变化。
    source_icon_digest: u64,
    icon_url: Option<String>,
    badges: Vec<String>,
    disabled: bool,
    tooltip: Option<String>,
    icon_name: &'static str,
    activatable: bool,
    show_toggle: bool,
    toggle_enabled: bool,
    badge_rows: FactoryVecDeque<ContentBadge>,
}

impl ContentListRow {
    pub(super) fn same_as(&self, entry: &ContentListEntry, activatable: bool) -> bool {
        let item = &entry.item;
        self.title == title_markup(&item.title, item.title_suffix.as_deref())
            && self.description == glib::markup_escape_text(&single_line(&item.description))
            && self.badges == item.badges
            && self.disabled == item.disabled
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
    type Init = ContentRowInit;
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
                set_orientation: gtk::Orientation::Horizontal,
                set_valign: gtk::Align::Center,
                set_halign: gtk::Align::Center,
                set_size_request: (40, 40),

                adw::Clamp {
                    set_maximum_size: 40,
                    set_tightening_threshold: 40,
                    set_halign: gtk::Align::Center,
                    set_valign: gtk::Align::Center,
                    #[watch]
                    set_visible: self.icon.is_some(),

                    gtk::Picture {
                        set_content_fit: gtk::ContentFit::Contain,
                        set_can_shrink: true,
                        #[watch]
                        set_paintable: self.icon.as_ref(),
                    },
                },

                gtk::Image {
                    set_icon_name: Some(self.icon_name),
                    set_pixel_size: 28,
                    set_valign: gtk::Align::Center,
                    set_halign: gtk::Align::Center,
                    set_size_request: (40, 40),
                    add_css_class: "dim-label",
                    #[watch]
                    set_visible: self.icon.is_none(),
                },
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

            #[name(toggle_switch)]
            add_suffix = &gtk::Switch {
                set_valign: gtk::Align::Center,
                set_visible: self.show_toggle,
                #[track = "self.disabled == toggle_switch.is_active()"]
                #[block_signal(toggle_handler)]
                set_active: !self.disabled,
                #[watch]
                set_sensitive: self.toggle_enabled,
                #[watch]
                set_tooltip_text: Some(self.toggle_tooltip()),

                connect_active_notify[input = sender.input_sender().clone(), index] => move |switch| {
                    let _ = input.send(ContentRowMsg::ActiveChanged {
                        index: index.clone(),
                        active: switch.is_active(),
                    });
                } @toggle_handler,
            },

            connect_activated[sender, index] => move |_| {
                let _ = sender.output(ContentRowOut::Activated(index.clone()));
            },
        }
    }

    fn init_model(init: Self::Init, _index: &DynamicIndex, _sender: FactorySender<Self>) -> Self {
        let ContentRowInit {
            entry,
            activatable,
            show_toggle,
            toggle_enabled,
        } = init;
        let ContentListEntry {
            item,
            icon,
            icon_digest,
        } = entry;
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
            icon,
            source_icon_digest: icon_digest,
            icon_url: item.icon_url,
            badges: item.badges,
            disabled: item.disabled,
            tooltip: item.tooltip,
            icon_name: item.icon_name,
            activatable,
            show_toggle,
            toggle_enabled,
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
        let badges_widget = self.badge_rows.widget();
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            ContentRowMsg::Icon { icon } => {
                self.icon = Some(icon);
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
