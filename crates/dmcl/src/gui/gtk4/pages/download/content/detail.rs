//! 项目详情对话框：项目信息、推荐下载项与按游戏版本分组的下载列表。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{
    Channel, ContentType, LoaderTag, ProjectRef, ProjectSummary, ProjectVersion, Providers,
    Relation, VersionFilter, VersionSummary,
};
use dmcl_mirror::Source;

use super::confirm::{ConfirmDialog, ConfirmInit, ConfirmOut};
use super::versions::{VersionBrowser, VersionBrowserInit};
use crate::gui::gtk4::widgets::online_icon::{IconCache, OnlineIcon, spawn_icon_load};
use crate::gui::gtk4::{DIALOG_HORIZONTAL_PADDING, DIALOG_VERTICAL_PADDING};

/// 详情对话框初始化参数。
pub(crate) struct DetailInit {
    pub(crate) window: gtk::Window,
    pub(crate) summary: ProjectSummary,
    pub(crate) providers: Arc<Providers>,
    pub(crate) source: Source,
    pub(crate) icons: IconCache,
    pub(crate) game_version: Option<String>,
    /// 检索时选择的加载器 id。
    pub(crate) loader: Option<String>,
    /// 实例的目标游戏版本与加载器；确认框据此判断所选版本是否兼容。
    pub(crate) instance_game_version: Option<String>,
    pub(crate) instance_loader: Option<String>,
    pub(crate) kind: ContentType,
    pub(crate) concurrency: usize,
}

/// 详情对话框发给页面的消息。
#[derive(Debug)]
pub(crate) enum DetailMsg {
    Closed,
    Chosen(Box<VersionSummary>),
    IconLoaded(Option<gtk::gdk::Texture>),
    FitCategories,
    ConfirmOut(ConfirmOut),
}

/// 详情对话框发给主下载页的回调。
#[derive(Debug)]
pub(crate) enum DetailOut {
    Chosen {
        summary: Box<ProjectSummary>,
        version: Box<ProjectVersion>,
        optional: Vec<Relation>,
    },
    Closed,
}

struct CategoryLayout {
    names: Vec<String>,
    title_row: gtk::Box,
    title_label: gtk::Label,
    categories_label: gtk::Label,
    link_button: gtk::LinkButton,
}

pub(crate) struct DetailDialog {
    dialog: adw::Dialog,
    window: gtk::Window,
    summary: ProjectSummary,
    header_icon: OnlineIcon,
    categories_text: Option<String>,
    category_layout: Option<CategoryLayout>,
    provider_label: &'static str,
    providers: Arc<Providers>,
    source: Source,
    icons: IconCache,
    browser: Controller<VersionBrowser>,
    confirm_dialog: Option<Controller<ConfirmDialog>>,
    instance_game_version: Option<String>,
    instance_loader: Option<String>,
    concurrency: usize,
}

impl DetailDialog {
    fn fit_categories(&mut self) {
        if let Some(layout) = &self.category_layout {
            self.categories_text = fit_categories_text(layout);
        }
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for DetailDialog {
    type Init = DetailInit;
    type Input = DetailMsg;
    type Output = DetailOut;

    view! {
        adw::Dialog {
            set_title: "项目详情",
            set_content_width: 760,
            set_content_height: 720,
            connect_closed[sender] => move |_| {
                sender.input(DetailMsg::Closed);
            },

            #[wrap(Some)]
            set_child = &adw::ToolbarView {
                add_top_bar = &adw::HeaderBar {},

                #[wrap(Some)]
                set_content = &gtk::ScrolledWindow {
                    set_vexpand: true,
                    set_hscrollbar_policy: gtk::PolicyType::Never,

                    gtk::Box {
                        set_orientation: gtk::Orientation::Vertical,
                        set_spacing: 18,
                        set_margin_top: DIALOG_VERTICAL_PADDING,
                        set_margin_bottom: DIALOG_VERTICAL_PADDING,
                        set_margin_start: DIALOG_HORIZONTAL_PADDING,
                        set_margin_end: DIALOG_HORIZONTAL_PADDING,

                        gtk::Box {
                            set_orientation: gtk::Orientation::Horizontal,
                            set_spacing: 16,

                            #[local_ref]
                            header_icon_widget -> gtk::Box {
                                set_valign: gtk::Align::Start,
                            },

                            gtk::Box {
                                set_orientation: gtk::Orientation::Vertical,
                                set_spacing: 6,
                                set_hexpand: true,
                                set_valign: gtk::Align::Start,

                                #[name(title_row)]
                                gtk::Box {
                                    set_orientation: gtk::Orientation::Horizontal,
                                    set_spacing: 10,

                                    gtk::Box {
                                        set_orientation: gtk::Orientation::Horizontal,
                                        set_spacing: 10,
                                        set_hexpand: true,

                                        #[name(title_label)]
                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_valign: gtk::Align::Baseline,
                                            set_wrap: false,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_tooltip_text: Some(&model.summary.name),
                                            add_css_class: "title-1",
                                            set_label: &model.summary.name,
                                        },

                                        #[name(categories_label)]
                                        gtk::Label {
                                            set_xalign: 0.0,
                                            set_valign: gtk::Align::Baseline,
                                            set_wrap: false,
                                            set_hexpand: true,
                                            set_ellipsize: gtk::pango::EllipsizeMode::End,
                                            set_use_markup: false,
                                            add_css_class: "dim-label",
                                            #[watch]
                                            set_visible: model.categories_text.is_some(),
                                            #[watch]
                                            set_label: model.categories_text.as_deref().unwrap_or_default(),
                                        },
                                    },

                                    #[name(link_button)]
                                    gtk::LinkButton {
                                        set_label: model.provider_label,
                                        set_uri: &model.summary.page_url,
                                        set_valign: gtk::Align::Start,
                                        set_visible: !model.summary.page_url.is_empty(),
                                    },
                                },

                                gtk::Label {
                                    set_xalign: 0.0,
                                    set_wrap: true,
                                    set_use_markup: false,
                                    set_visible: !model.summary.description.is_empty(),
                                    set_label: &model.summary.description,
                                },
                            },
                        },

                        #[local_ref]
                        browser_widget -> gtk::Stack {},
                    },
                },
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let DetailInit {
            window,
            summary,
            providers,
            source,
            icons,
            game_version,
            loader,
            instance_game_version,
            instance_loader,
            kind,
            concurrency,
        } = init;

        let recommendations_enabled =
            super::allows_recommendations(kind, game_version.as_deref(), loader.as_deref());
        let browser = VersionBrowser::builder()
            .launch(VersionBrowserInit {
                providers: Arc::clone(&providers),
                project: summary.project.clone(),
                game_version,
                loader,
                recommendations_enabled,
            })
            .forward(sender.input_sender(), DetailMsg::Chosen);
        let categories_text = categories_text(&summary);
        let category_names: Vec<String> = summary
            .categories
            .iter()
            .map(|category| category.name.clone())
            .filter(|name| !name.is_empty())
            .collect();
        let provider_label = summary.project.provider.display_name();
        let header_icon = OnlineIcon::new(72, 72, super::content_icon_name(kind), 48);
        header_icon.widget().set_valign(gtk::Align::Start);
        let icon_url = summary.icon_url.clone();
        let icon_source = source.clone();
        let icon_cache = Arc::clone(&icons);
        let mut model = DetailDialog {
            dialog: root.clone(),
            window: window.clone(),
            summary,
            header_icon,
            categories_text,
            category_layout: None,
            provider_label,
            providers,
            source,
            icons,
            browser,
            confirm_dialog: None,
            instance_game_version,
            instance_loader,
            concurrency,
        };
        let header_icon_widget = model.header_icon.widget().clone();
        let browser_widget = model.browser.widget().clone();
        let widgets = view_output!();

        model.category_layout = Some(CategoryLayout {
            names: category_names,
            title_row: widgets.title_row.clone(),
            title_label: widgets.title_label.clone(),
            categories_label: widgets.categories_label.clone(),
            link_button: widgets.link_button.clone(),
        });
        model.fit_categories();

        // 图标地址在搜索结果里已经知道，弹窗时立即开始加载，不等待版本信息。
        if let Some(url) = icon_url {
            let sender = sender.clone();
            spawn_icon_load(icon_source, icon_cache, url, move |icon| {
                let _ = sender.input_sender().send(DetailMsg::IconLoaded(icon));
            });
        }
        let fit_title_row = widgets.title_row.clone();
        let surface_watched = Rc::new(Cell::new(false));
        model.dialog.connect_map(move |_| {
            if !surface_watched.replace(true)
                && let Some(surface) = fit_title_row.native().and_then(|native| native.surface())
            {
                let width_sender = sender.clone();
                surface.connect_width_notify(move |_| {
                    let _ = width_sender.input_sender().send(DetailMsg::FitCategories);
                });
            }
            let idle_sender = sender.clone();
            glib::idle_add_local_once(move || {
                let _ = idle_sender.input_sender().send(DetailMsg::FitCategories);
            });
        });
        model.dialog.present(Some(&window));
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        match message {
            DetailMsg::Closed => {
                let _ = sender.output(DetailOut::Closed);
            }
            DetailMsg::Chosen(version) => {
                if self.confirm_dialog.is_some() {
                    return;
                }
                let controller = ConfirmDialog::builder()
                    .launch(ConfirmInit {
                        window: self.window.clone(),
                        summary: self.summary.clone(),
                        version: *version,
                        providers: Arc::clone(&self.providers),
                        source: self.source.clone(),
                        icons: Arc::clone(&self.icons),
                        instance_game_version: self.instance_game_version.clone(),
                        instance_loader: self.instance_loader.clone(),
                        concurrency: self.concurrency,
                    })
                    .forward(sender.input_sender(), DetailMsg::ConfirmOut);
                self.confirm_dialog = Some(controller);
            }
            DetailMsg::IconLoaded(icon) => {
                self.header_icon.set_icon(icon.as_ref());
            }
            DetailMsg::FitCategories => self.fit_categories(),
            DetailMsg::ConfirmOut(out) => match out {
                ConfirmOut::Add { version, optional } => {
                    let _ = sender.output(DetailOut::Chosen {
                        summary: Box::new(self.summary.clone()),
                        version,
                        optional,
                    });
                }
                ConfirmOut::Closed => self.confirm_dialog = None,
            },
        }
    }
}

fn categories_text(summary: &ProjectSummary) -> Option<String> {
    let names: Vec<&str> = summary
        .categories
        .iter()
        .map(|category| category.name.as_str())
        .filter(|name| !name.is_empty())
        .collect();
    (!names.is_empty()).then(|| names.join(" / "))
}

fn fit_categories_text(layout: &CategoryLayout) -> Option<String> {
    let CategoryLayout {
        names,
        title_row,
        title_label,
        categories_label,
        link_button,
    } = layout;
    if names.is_empty() {
        return None;
    }
    let full = names.join(" / ");
    let row_width = title_row.width();
    if row_width <= 0 {
        return Some(full);
    }
    let link_width = if link_button.is_visible() {
        link_button.measure(gtk::Orientation::Horizontal, -1).1
    } else {
        0
    };
    let title_width = title_label.measure(gtk::Orientation::Horizontal, -1).1;
    let spacing = title_row.spacing() * 2;
    let budget = row_width - link_width - spacing - title_width;
    if budget <= 0 {
        return None;
    }

    let mut text = String::new();
    for (index, name) in names.iter().enumerate() {
        let candidate = if index == 0 {
            name.clone()
        } else {
            format!(" / {name}")
        };
        let next = if text.is_empty() {
            candidate
        } else {
            format!("{text}{candidate}")
        };
        let width = categories_label
            .create_pango_layout(Some(&next))
            .pixel_size()
            .0;
        if width > budget {
            if index == 0 && names.len() > 1 {
                let collapsed = format!("{next} /...");
                let collapsed_width = categories_label
                    .create_pango_layout(Some(&collapsed))
                    .pixel_size()
                    .0;
                return (collapsed_width <= budget).then_some(collapsed);
            }
            if index > 0 {
                let collapsed = format!("{text} /...");
                let collapsed_width = categories_label
                    .create_pango_layout(Some(&collapsed))
                    .pixel_size()
                    .0;
                return (collapsed_width <= budget).then_some(collapsed);
            }
            return None;
        }
        text = next;
    }
    Some(text)
}

fn channel_label(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "正式版",
        Channel::Beta | Channel::Alpha => "测试版",
    }
}

fn loaders_label(loaders: &[LoaderTag]) -> String {
    if loaders.is_empty() {
        "—".to_string()
    } else {
        loaders
            .iter()
            .map(|loader| loader.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

fn version_suffix(version: &VersionSummary, downloadable: bool) -> String {
    let mut parts = vec![channel_label(version.channel).to_string()];
    if !version.loaders.is_empty() {
        parts.push(loaders_label(&version.loaders));
    }
    if !downloadable {
        parts.push("没有可用下载地址".to_string());
    }
    parts.join(" · ")
}

pub(super) fn channel_letter(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "R",
        Channel::Beta => "B",
        Channel::Alpha => "A",
    }
}

pub(super) fn channel_icon_class(channel: Channel) -> &'static str {
    match channel {
        Channel::Release => "dmcl-channel-release",
        Channel::Beta => "dmcl-channel-beta",
        Channel::Alpha => "dmcl-channel-alpha",
    }
}

pub(super) fn download_title(version: &VersionSummary) -> String {
    if !version.display_name.trim().is_empty() {
        return version.display_name.clone();
    }
    version
        .primary_file()
        .map(|file| file.filename.clone())
        .unwrap_or_else(|| version.version.clone().unwrap_or_default())
}

pub(super) fn download_title_markup(version: &VersionSummary, downloadable: bool) -> String {
    let title = glib::markup_escape_text(&download_title(version));
    let suffix = glib::markup_escape_text(&version_suffix(version, downloadable));
    format!("{title} <span size=\"small\" alpha=\"60%\">{suffix}</span>")
}

pub(super) fn published_label(version: &VersionSummary) -> String {
    let published = version.published;
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        published.year(),
        u8::from(published.month()),
        published.day(),
        published.hour(),
        published.minute(),
        published.second()
    )
}

pub(super) fn is_downloadable(version: &VersionSummary) -> bool {
    version
        .primary_file()
        .and_then(|file| file.url.as_deref())
        .is_some()
}

/// 一个下载版本行（推荐区和分组列表共用）。
pub(super) fn download_row(
    version: VersionSummary,
    on_chosen: impl Fn(VersionSummary) + 'static,
) -> adw::ActionRow {
    let downloadable = is_downloadable(&version);
    let row = adw::ActionRow::builder()
        .use_markup(true)
        .activatable(downloadable)
        .sensitive(downloadable)
        .title(download_title_markup(&version, downloadable))
        .title_lines(1)
        .subtitle(published_label(&version))
        .subtitle_lines(1)
        .build();
    let channel = version.channel;
    let badge = gtk::Label::builder()
        .label(channel_letter(channel))
        .halign(gtk::Align::Center)
        .valign(gtk::Align::Center)
        .width_request(24)
        .height_request(24)
        .build();
    badge.add_css_class("dmcl-channel-icon");
    badge.add_css_class(channel_icon_class(channel));
    row.add_prefix(&badge);
    row.connect_activated(move |_| {
        on_chosen(version.clone());
    });
    row
}

/// 按游戏版本分组的可折叠下载列表小节；展开时才加载该游戏版本的具体版本。
#[derive(Debug)]
pub(crate) enum SectionMsg {
    Expanded,
    Loaded(Result<Vec<VersionSummary>, String>),
}

pub(crate) struct VersionSection {
    title: String,
    project: ProjectRef,
    providers: Arc<Providers>,
    loading: bool,
    loaded: bool,
    root: Option<adw::ExpanderRow>,
    status_row: adw::PreferencesRow,
    status_spinner: adw::Spinner,
    status_label: gtk::Label,
    rows: Vec<adw::ActionRow>,
}

impl VersionSection {
    fn set_status(&self, text: &str, loading: bool) {
        self.status_label.set_text(text);
        self.status_spinner.set_visible(loading);
        self.status_row.set_visible(true);
    }
}

#[relm4::factory(pub(crate))]
impl FactoryComponent for VersionSection {
    type Init = (String, ProjectRef, Arc<Providers>);
    type Input = SectionMsg;
    type Output = Box<VersionSummary>;
    type CommandOutput = ();
    type ParentWidget = gtk::ListBox;
    type Index = DynamicIndex;

    view! {
        adw::ExpanderRow {
            set_title: &self.title,
            set_use_markup: false,
            set_show_enable_switch: false,
            set_expanded: false,
            connect_expanded_notify[sender] => move |row| {
                if row.is_expanded() {
                    sender.input(SectionMsg::Expanded);
                }
            },
        }
    }

    fn init_model(
        (title, project, providers): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        let status_spinner = adw::Spinner::new();
        status_spinner.set_valign(gtk::Align::Center);
        let status_label = gtk::Label::new(Some("正在加载版本…"));
        status_label.set_valign(gtk::Align::Center);
        let status_content = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        status_content.set_halign(gtk::Align::Center);
        status_content.set_valign(gtk::Align::Center);
        status_content.set_margin_top(12);
        status_content.set_margin_bottom(12);
        status_content.append(&status_spinner);
        status_content.append(&status_label);
        let status_row = adw::PreferencesRow::builder()
            .child(&status_content)
            .build();
        status_row.set_visible(false);
        Self {
            title,
            project,
            providers,
            loading: false,
            loaded: false,
            root: None,
            status_row,
            status_spinner,
            status_label,
            rows: Vec::new(),
        }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        root: Self::Root,
        _returned_widget: &gtk::ListBoxRow,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        root.add_row(&self.status_row);
        self.root = Some(root.clone());
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, message: Self::Input, sender: FactorySender<Self>) {
        match message {
            SectionMsg::Expanded => {
                if self.loading || self.loaded {
                    return;
                }
                self.loading = true;
                self.set_status("正在加载版本…", true);
                let providers = Arc::clone(&self.providers);
                let project = self.project.clone();
                let game_version = self.title.clone();
                relm4::spawn(async move {
                    let result = match providers.get(project.provider) {
                        Some(provider) => provider
                            .versions(
                                &project.id,
                                &VersionFilter {
                                    game_version: Some(game_version),
                                    loader: None,
                                    channel: None,
                                    limit: u32::MAX,
                                },
                            )
                            .await
                            .map_err(|err| format!("{err:#}")),
                        None => Err("未注册该下载源".to_string()),
                    };
                    let _ = sender.input_sender().send(SectionMsg::Loaded(result));
                });
            }
            SectionMsg::Loaded(result) => {
                self.loading = false;
                match result {
                    Ok(mut versions) => {
                        self.loaded = true;
                        versions.sort_by(|a, b| {
                            b.published.cmp(&a.published).then_with(|| b.id.cmp(&a.id))
                        });
                        if versions.is_empty() {
                            self.set_status("没有可用版本", false);
                        } else {
                            self.status_row.set_visible(false);
                        }
                        if let Some(root) = &self.root {
                            for row in self.rows.drain(..) {
                                root.remove(&row);
                            }
                            let output = sender.output_sender().clone();
                            for version in versions {
                                let output = output.clone();
                                let row = download_row(version, move |version| {
                                    let _ = output.send(Box::new(version));
                                });
                                root.add_row(&row);
                                self.rows.push(row);
                            }
                        }
                    }
                    Err(err) => {
                        self.loaded = false;
                        self.set_status(&format!("加载失败：{err}"), false);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_labels_are_localized() {
        assert_eq!(channel_label(Channel::Release), "正式版");
        assert_eq!(channel_label(Channel::Beta), "测试版");
        assert_eq!(channel_label(Channel::Alpha), "测试版");
    }
}
