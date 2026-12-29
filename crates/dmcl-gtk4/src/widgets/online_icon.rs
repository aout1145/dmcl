//! 在线图标：全局 LRU 缓存与加载解码。

use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, LazyLock};

use dmcl_cache::BoundedCache;
use dmcl_mirror::Source;
use relm4::gtk::gdk;
use relm4::gtk::glib;

/// 全局 LRU 缓存保留的已解码纹理数量上限。
const ICON_CACHE_CAPACITY: usize = 64;

/// 在线图标缓存：URL → 已解码纹理；只缓存成功结果，按 LRU 淘汰。
pub(crate) struct IconCacheData {
    state: BoundedCache<String, gdk::Texture>,
}

/// 全局共享的图标缓存句柄。
pub(crate) type IconCache = Arc<IconCacheData>;

impl IconCacheData {
    fn new() -> Self {
        Self {
            state: BoundedCache::new(ICON_CACHE_CAPACITY),
        }
    }

    fn get(&self, url: &str) -> Option<gdk::Texture> {
        self.state.get(url)
    }

    fn insert(&self, url: &str, texture: gdk::Texture) {
        self.state.insert(url.to_string(), texture);
    }
}

/// 全进程共用的在线图标缓存，各页面和详情对话框共享，避免重复下载同一图标。
static ICON_CACHE: LazyLock<IconCache> = LazyLock::new(|| Arc::new(IconCacheData::new()));

pub(crate) fn icon_cache() -> IconCache {
    Arc::clone(&ICON_CACHE)
}

fn hash_icon(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// 解码本地图标字节；摘要即使解码失败也返回，用来判断图标有没有变化。
pub(crate) fn decode_texture(bytes: Vec<u8>) -> (u64, Option<gdk::Texture>) {
    let digest = hash_icon(&bytes);
    let texture = gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok();
    (digest, texture)
}

async fn download_icon(source: &Source, url: &str) -> Option<Vec<u8>> {
    let response = source.client().get(url).send().await.ok()?;
    let response = response.error_for_status().ok()?;
    let bytes = response.bytes().await.ok()?;
    Some(bytes.to_vec())
}

async fn decode_online_icon(bytes: Vec<u8>) -> Option<gdk::Texture> {
    tokio::task::spawn_blocking(move || {
        gdk::Texture::from_bytes(&glib::Bytes::from_owned(bytes)).ok()
    })
    .await
    .ok()
    .flatten()
}

/// 按 URL 取在线图标，命中缓存时直接返回已解码纹理；失败不写入缓存。
pub(crate) async fn load_icon(
    source: &Source,
    cache: &IconCache,
    url: &str,
) -> Option<gdk::Texture> {
    if let Some(texture) = cache.get(url) {
        return Some(texture);
    }
    let bytes = download_icon(source, url).await?;
    let texture = decode_online_icon(bytes).await?;
    cache.insert(url, texture.clone());
    Some(texture)
}
