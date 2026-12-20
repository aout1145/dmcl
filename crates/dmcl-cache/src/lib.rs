//! 进程内缓存基础设施：调用方自建的有界 LRU 与进程级文件摘要缓存。
//!
//! 这些缓存只保存可以重新计算的数据；HTTP 响应缓存属于取数层，收在 `dmcl-mirror` 内部。

mod file_hash;
mod store;

pub use file_hash::{FILE_HASH_CACHE, FileHashCache};
pub use store::BoundedCache;
