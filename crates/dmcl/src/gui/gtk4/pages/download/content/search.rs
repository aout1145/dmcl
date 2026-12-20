//! 内容下载页的检索侧：筛选控件、在线搜索结果、详情入口与列表展示。

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::gtk::glib;
use relm4::prelude::*;

use dmcl_content::{
    ContentType, LoaderTag, ProjectSummary, ProviderId, ProviderOptions, SearchPage, SearchQuery,
};
use dmcl_mcmeta::source::McMetaSource;
use dmcl_mirror::Source;

use super::detail::{DetailDialog, DetailInit};
use super::download::DownloadMsg;
use super::{ContentDownloadPage, ContentMsg};
use crate::gui::gtk4::widgets::content_list::{ContentListEntry, ContentListItem, ContentListMsg};

/// 搜索每页条数。
const SEARCH_LIMIT: u32 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SearchState {
    Loading,
    Ready,
    Empty,
    Failed,
}

impl SearchState {
    pub(super) fn stack_page(self) -> &'static str {
        match self {
            Self::Loading => "loading",
            Self::Ready => "list",
            Self::Empty => "empty",
            Self::Failed => "failed",
        }
    }
}

#[derive(Debug)]
pub(crate) enum SearchMsg {
    Search,
    LoadMore,
    SearchLoaded {
        generation: u64,
        result: Result<SearchPage, String>,
        append: bool,
    },
    RowOpen(usize),
    GameVersionsLoaded(Result<Vec<String>, String>),
    ProviderOptionsLoaded {
        generation: u64,
        provider: ProviderId,
        result: Result<ProviderOptions, String>,
    },
    ProviderSelected(u32),
    GameVersionSelected(u32),
    CategorySelected(u32),
    SortSelected(u32),
    LoaderSelected(u32),
    NameChanged(String),
    /// 在线结果列表不显示本地内容的功能按钮；保留分支满足输出类型。
    ListActionIgnored,
}

impl ContentDownloadPage {
    pub(super) fn handle_search(&mut self, message: SearchMsg, sender: ComponentSender<Self>) {
        match message {
            SearchMsg::Search => self.start_search(&sender),
            SearchMsg::LoadMore => self.load_more(&sender),
            SearchMsg::SearchLoaded {
                generation,
                result,
                append,
            } => {
                if generation != self.search_gen {
                    return;
                }
                if append {
                    self.loading_more = false;
                    match result {
                        Ok(page) => {
                            let new_items = page.items;
                            let received = new_items.len();
                            if let Some(total) = page.total {
                                self.total = Some(total);
                            }
                            let entries = new_items
                                .iter()
                                .map(|summary| content_list_entry(summary, self.kind))
                                .collect();
                            self.results.extend(new_items);
                            self.has_more = page_has_more(self.total, self.results.len(), received);
                            self.error = None;
                            self.update_results_title();
                            let _ = self
                                .list
                                .sender()
                                .send(ContentListMsg::AppendItems(entries));
                        }
                        Err(err) => {
                            self.update_results_title();
                            self.shell
                                .page_toast(&self.page_toast, &format!("加载更多失败：{err}"));
                        }
                    }
                    return;
                }
                match result {
                    Ok(page) if page.items.is_empty() => {
                        self.search_state = SearchState::Empty;
                        self.error = None;
                        self.results.clear();
                        self.total = page.total;
                        self.has_more = false;
                        self.list.widget().set_title("");
                        let _ = self
                            .list
                            .sender()
                            .send(ContentListMsg::SetItems(Vec::new()));
                    }
                    Ok(page) => {
                        let received = page.items.len();
                        self.search_state = SearchState::Ready;
                        self.error = None;
                        self.results = page.items;
                        self.total = page.total;
                        self.has_more = page_has_more(self.total, self.results.len(), received);
                        self.update_results_title();
                        let entries = self
                            .results
                            .iter()
                            .map(|summary| content_list_entry(summary, self.kind))
                            .collect();
                        let _ = self.list.sender().send(ContentListMsg::SetItems(entries));
                    }
                    Err(err) => {
                        self.search_state = SearchState::Failed;
                        self.error = Some(glib::markup_escape_text(&err).to_string());
                        self.results.clear();
                        self.total = None;
                        self.has_more = false;
                        self.list.widget().set_title("");
                        let _ = self
                            .list
                            .sender()
                            .send(ContentListMsg::SetItems(Vec::new()));
                    }
                }
            }
            SearchMsg::RowOpen(index) => {
                let Some(summary) = self.results.get(index).cloned() else {
                    return;
                };
                let loader = if self.kind == ContentType::Mod {
                    self.loader.clone()
                } else {
                    None
                };
                let controller = DetailDialog::builder()
                    .launch(DetailInit {
                        window: self.window.clone(),
                        summary,
                        providers: Arc::clone(&self.providers),
                        source: self.source.clone(),
                        icons: Arc::clone(&self.icons),
                        game_version: self.game_version.clone(),
                        loader,
                        instance_game_version: self.instance_game_version.clone(),
                        instance_loader: self.instance_loader.clone(),
                        kind: self.kind,
                        concurrency: self.config.read().download.max_connections.max(1),
                    })
                    .forward(sender.input_sender(), |out| {
                        ContentMsg::Download(DownloadMsg::DetailOut(out))
                    });
                self.detail_dialog = Some(controller);
            }
            SearchMsg::GameVersionsLoaded(Ok(versions)) => {
                let current = self.game_version.clone();
                let mut options = vec![None];
                for version in versions {
                    if !options.contains(&Some(version.clone())) {
                        options.push(Some(version));
                    }
                }
                if let Some(current) = &current
                    && !options
                        .iter()
                        .any(|value| value.as_deref() == Some(current.as_str()))
                {
                    options.push(Some(current.clone()));
                }
                self.game_version_options = options;
                self.sync_game_version_dropdown();
            }
            SearchMsg::GameVersionsLoaded(Err(err)) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("获取游戏版本失败：{err}"));
            }
            SearchMsg::ProviderOptionsLoaded {
                generation,
                provider,
                result,
            } => {
                if generation != self.options_gen || provider != self.provider {
                    return;
                }
                match result {
                    Ok(options) => {
                        self.categories = std::iter::once(None)
                            .chain(options.categories.into_iter().map(Some))
                            .collect();
                        if let Some(selected) = &self.category
                            && !self
                                .categories
                                .iter()
                                .any(|item| item.as_ref().is_some_and(|c| &c.id == selected))
                        {
                            self.category = None;
                        }
                        self.sync_category_dropdown();
                        if self.kind == ContentType::Mod {
                            let mut loaders: Vec<Option<LoaderTag>> = vec![None];
                            for loader in options.loaders {
                                if !loaders
                                    .iter()
                                    .flatten()
                                    .any(|existing| existing.id == loader.id)
                                {
                                    loaders.push(Some(loader));
                                }
                            }
                            if let Some(current) = &self.loader
                                && !loaders
                                    .iter()
                                    .flatten()
                                    .any(|existing| existing.id == *current)
                            {
                                loaders
                                    .push(Some(LoaderTag::new(current.clone(), current.clone())));
                            }
                            self.loader_options = loaders;
                            self.sync_loader_dropdown();
                        }
                        self.sort_options = options.sorts;
                        if !self
                            .sort_options
                            .iter()
                            .any(|option| option.id == self.sort)
                        {
                            self.sort = self
                                .sort_options
                                .first()
                                .map(|option| option.id.clone())
                                .unwrap_or_default();
                        }
                        self.sync_sort_dropdown();
                    }
                    Err(err) => {
                        self.shell
                            .page_toast(&self.page_toast, &format!("获取检索选项失败：{err}"));
                    }
                }
                self.start_search(&sender);
            }
            SearchMsg::ProviderSelected(index) => {
                let Some(provider) = self.provider_ids.get(index as usize).copied() else {
                    return;
                };
                if provider == self.provider {
                    return;
                }
                self.provider = provider;
                self.category = None;
                self.categories = vec![None];
                self.sync_category_dropdown();
                self.sort_options = Vec::new();
                self.sort = String::new();
                self.sync_sort_dropdown();
                if self.kind == ContentType::Mod {
                    let current = self.loader.as_ref().map(|id| {
                        self.loader_options
                            .iter()
                            .flatten()
                            .find(|tag| &tag.id == id)
                            .cloned()
                            .unwrap_or_else(|| LoaderTag::new(id.clone(), id.clone()))
                    });
                    self.loader_options = std::iter::once(None).chain(current.map(Some)).collect();
                    self.sync_loader_dropdown();
                }
                self.reset_search();
                self.load_provider_options(&sender);
            }
            SearchMsg::GameVersionSelected(index) => {
                self.game_version = self
                    .game_version_options
                    .get(index as usize)
                    .cloned()
                    .flatten();
                self.start_search(&sender);
            }
            SearchMsg::CategorySelected(index) => {
                self.category = self
                    .categories
                    .get(index as usize)
                    .and_then(|item| item.as_ref())
                    .map(|category| category.id.clone());
                self.start_search(&sender);
            }
            SearchMsg::SortSelected(index) => {
                let Some(sort) = self.sort_options.get(index as usize).cloned() else {
                    return;
                };
                self.sort = sort.id;
                self.start_search(&sender);
            }
            SearchMsg::LoaderSelected(index) => {
                self.loader = self
                    .loader_options
                    .get(index as usize)
                    .and_then(|option| option.as_ref())
                    .map(|tag| tag.id.clone());
                self.start_search(&sender);
            }
            SearchMsg::NameChanged(text) => self.text = text,
            SearchMsg::ListActionIgnored => {}
        }
    }

    pub(super) fn load_provider_options(&mut self, sender: &ComponentSender<Self>) {
        self.options_gen += 1;
        let generation = self.options_gen;
        let provider_id = self.provider;
        let kind = self.kind;
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = providers
                .options(provider_id, kind)
                .await
                .map_err(|err| format!("{err:#}"));
            let _ =
                sender
                    .input_sender()
                    .send(ContentMsg::Search(SearchMsg::ProviderOptionsLoaded {
                        generation,
                        provider: provider_id,
                        result,
                    }));
        });
    }

    fn sync_game_version_dropdown(&self) {
        let labels: Vec<String> = self
            .game_version_options
            .iter()
            .map(|value| game_version_label(value.as_deref()))
            .collect();
        let selected = self
            .game_version_options
            .iter()
            .position(|value| *value == self.game_version)
            .unwrap_or(0) as u32;
        sync_dropdown(
            &self.game_version_dropdown,
            &labels,
            selected,
            &self.syncing,
        );
    }

    fn sync_category_dropdown(&self) {
        let labels: Vec<String> = self
            .categories
            .iter()
            .map(|category| {
                category
                    .as_ref()
                    .map(|category| category.name.clone())
                    .unwrap_or_else(|| "全部".to_string())
            })
            .collect();
        let selected = self
            .categories
            .iter()
            .position(|category| {
                category
                    .as_ref()
                    .is_some_and(|category| Some(&category.id) == self.category.as_ref())
            })
            .unwrap_or(0) as u32;
        sync_dropdown(&self.category_dropdown, &labels, selected, &self.syncing);
    }

    fn sync_loader_dropdown(&self) {
        let labels: Vec<String> = self
            .loader_options
            .iter()
            .map(|loader| loader_label(loader.as_ref()))
            .collect();
        let selected = self
            .loader_options
            .iter()
            .position(|loader| {
                loader
                    .as_ref()
                    .is_some_and(|tag| Some(&tag.id) == self.loader.as_ref())
            })
            .unwrap_or(0) as u32;
        sync_dropdown(&self.loader_dropdown, &labels, selected, &self.syncing);
    }

    fn sync_sort_dropdown(&self) {
        let labels: Vec<String> = self
            .sort_options
            .iter()
            .map(|option| option.name.clone())
            .collect();
        let selected = self
            .sort_options
            .iter()
            .position(|option| option.id == self.sort)
            .unwrap_or(0) as u32;
        sync_dropdown(&self.sort_dropdown, &labels, selected, &self.syncing);
    }

    fn search_query(&self, offset: u32) -> SearchQuery {
        SearchQuery {
            text: self.text.trim().to_string(),
            kind: self.kind,
            game_version: self.game_version.clone(),
            loader: if self.kind == ContentType::Mod {
                self.loader.clone()
            } else {
                None
            },
            category: self.category.clone(),
            sort: self.sort.clone(),
            offset,
            limit: SEARCH_LIMIT,
        }
    }

    fn update_results_title(&self) {
        if self.results.is_empty() {
            self.list.widget().set_title("");
            return;
        }
        let title = match self.total {
            Some(total) => format!("搜索结果（{total}）"),
            None => "搜索结果".to_string(),
        };
        self.list.widget().set_title(&title);
    }

    /// 清空当前搜索结果并作废在途请求；选项加载期间旧平台的结果不能再被点击。
    fn reset_search(&mut self) {
        self.search_gen += 1;
        self.search_state = SearchState::Loading;
        self.error = None;
        self.results.clear();
        self.total = None;
        self.has_more = false;
        self.loading_more = false;
        self.list.widget().set_title("");
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetItems(Vec::new()));
    }

    fn start_search(&mut self, sender: &ComponentSender<Self>) {
        self.reset_search();
        let generation = self.search_gen;

        let provider_id = self.provider;
        let query = self.search_query(0);
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = providers
                .search(provider_id, &query)
                .await
                .map_err(|err| format!("{err:#}"));
            let _ = sender
                .input_sender()
                .send(ContentMsg::Search(SearchMsg::SearchLoaded {
                    generation,
                    result,
                    append: false,
                }));
        });
    }

    fn load_more(&mut self, sender: &ComponentSender<Self>) {
        if self.search_state != SearchState::Ready || self.loading_more || !self.has_more {
            return;
        }
        self.loading_more = true;
        let generation = self.search_gen;
        let provider_id = self.provider;
        let query = self.search_query(self.results.len() as u32);
        let providers = Arc::clone(&self.providers);
        let sender = sender.clone();
        relm4::spawn(async move {
            let result = providers
                .search(provider_id, &query)
                .await
                .map_err(|err| format!("{err:#}"));
            let _ = sender
                .input_sender()
                .send(ContentMsg::Search(SearchMsg::SearchLoaded {
                    generation,
                    result,
                    append: true,
                }));
        });
    }
}

pub(super) fn filter_dropdown(
    labels: &[String],
    selected: u32,
    sender: &ComponentSender<ContentDownloadPage>,
    syncing: &Rc<Cell<bool>>,
    map: fn(u32) -> SearchMsg,
    searchable: bool,
) -> gtk::DropDown {
    let dropdown = gtk::DropDown::builder()
        .model(&string_list(labels))
        .selected(selected)
        .hexpand(true)
        .valign(gtk::Align::Center)
        .build();
    if searchable {
        enable_dropdown_search(&dropdown);
    }
    dropdown.connect_selected_notify({
        let sender = sender.clone();
        let syncing = Rc::clone(syncing);
        move |dropdown| {
            if !syncing.get() {
                sender.input(ContentMsg::Search(map(dropdown.selected())));
            }
        }
    });
    dropdown
}

fn sync_dropdown(
    dropdown: &gtk::DropDown,
    labels: &[String],
    selected: u32,
    syncing: &Rc<Cell<bool>>,
) {
    syncing.set(true);
    dropdown.set_model(Some(&string_list(labels)));
    dropdown.set_selected(selected);
    syncing.set(false);
}

fn enable_dropdown_search(dropdown: &gtk::DropDown) {
    let expression = gtk::PropertyExpression::new(
        gtk::StringObject::static_type(),
        None::<gtk::Expression>,
        "string",
    );
    dropdown.set_expression(Some(expression));
    dropdown.set_enable_search(true);
}

pub(super) fn load_game_versions(source: Source, sender: ComponentSender<ContentDownloadPage>) {
    relm4::spawn(async move {
        let result = source
            .fetch_version_manifest()
            .await
            .map(|manifest| {
                manifest
                    .versions
                    .into_iter()
                    .map(|entry| entry.id)
                    .collect()
            })
            .map_err(|err| format!("{err:#}"));
        let _ = sender
            .input_sender()
            .send(ContentMsg::Search(SearchMsg::GameVersionsLoaded(result)));
    });
}

fn string_list(labels: &[String]) -> gtk::StringList {
    let values: Vec<&str> = labels.iter().map(String::as_str).collect();
    gtk::StringList::new(&values)
}

fn page_has_more(total: Option<u64>, loaded: usize, received: usize) -> bool {
    if received == 0 {
        return false;
    }
    match total {
        Some(total) => (loaded as u64) < total,
        None => received >= SEARCH_LIMIT as usize,
    }
}

pub(super) fn game_version_label(version: Option<&str>) -> String {
    version.unwrap_or("全部").to_string()
}

pub(super) fn loader_label(loader: Option<&LoaderTag>) -> String {
    loader
        .map(|loader| loader.name.clone())
        .unwrap_or_else(|| "全部".to_string())
}

fn ordered_loaders(summary: &ProjectSummary, kind: ContentType) -> Vec<&LoaderTag> {
    let mainstream: &[&str] = match kind {
        ContentType::Mod => &["fabric", "forge", "neoforge"],
        ContentType::ShaderPack => &["iris", "optifine"],
        ContentType::ResourcePack => &[],
    };
    let mut ordered: Vec<&LoaderTag> = mainstream
        .iter()
        .filter_map(|id| summary.loaders.iter().find(|loader| loader.id == *id))
        .collect();
    let mut others: Vec<&LoaderTag> = summary
        .loaders
        .iter()
        .filter(|loader| !ordered.iter().any(|picked| picked.id == loader.id))
        .collect();
    others.sort_by(|left, right| left.id.cmp(&right.id));
    others.dedup_by(|left, right| left.id == right.id);
    ordered.extend(others);
    ordered
}

fn content_list_entry(summary: &ProjectSummary, kind: ContentType) -> ContentListEntry {
    let loaders = ordered_loaders(summary, kind);
    let title_suffix = (!summary.categories.is_empty()).then(|| {
        summary
            .categories
            .iter()
            .map(|category| category.name.as_str())
            .collect::<Vec<_>>()
            .join(" / ")
    });
    let item = ContentListItem {
        title: summary.name.clone(),
        title_suffix,
        description: summary.description.clone(),
        badges: loaders.iter().map(|loader| loader.name.clone()).collect(),
        disabled: false,
        tooltip: None,
        icon_name: super::content_icon_name(kind),
        icon_url: summary.icon_url.clone(),
    };
    ContentListEntry {
        item,
        icon: None,
        icon_digest: 0,
    }
}

#[cfg(test)]
mod tests {
    use dmcl_content::{Category, LoaderTag, ProjectRef};

    use super::*;

    #[test]
    fn summary_maps_to_shared_list_item() {
        let summary = ProjectSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "p"),
            slug: "sodium".to_string(),
            page_url: String::new(),
            name: "Sodium".to_string(),
            description: "Faster rendering".to_string(),
            categories: vec![
                Category::new("optimization", "优化"),
                Category::new("library", "前置库"),
            ],
            loaders: vec![
                LoaderTag::new("quilt", "Quilt"),
                LoaderTag::new("paper", "Paper"),
                LoaderTag::new("neoforge", "NeoForge"),
                LoaderTag::new("fabric", "Fabric"),
            ],
            icon_url: None,
            kind: ContentType::Mod,
            downloads: 0,
        };

        let entry = content_list_entry(&summary, ContentType::Mod);
        assert_eq!(entry.item.title, "Sodium");
        assert_eq!(entry.item.title_suffix.as_deref(), Some("优化 / 前置库"));
        assert_eq!(entry.item.description, "Faster rendering");
        assert_eq!(entry.item.badges, ["Fabric", "NeoForge", "Paper", "Quilt"]);
        assert!(!entry.item.disabled);
    }
}
