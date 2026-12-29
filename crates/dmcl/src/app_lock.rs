//! 进程级单实例：同一配置目录同时只允许一个 `dacite` 进程。
//!
//! 锁是配置目录下 `dacite.lock` 上的操作系统文件锁，进程退出（含异常退出）时由系统释放。
//! 第二次启动时：GUI 在拿到锁失败后会尝试唤醒已有 GUI 的窗口再退出；CLI 或占用者不是 GUI
//! （没有监听唤醒请求）时直接报错。

use std::fs::OpenOptions;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use anyhow::{Context, Result};

use crate::config::Config;

/// 本次启动的身份：GUI 会监听唤醒请求，CLI 不会。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Role {
    Gui,
    Cli,
}

/// 尝试成为唯一实例的结果。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcquireOutcome {
    /// 当前进程拿到了锁，独占锁持有到进程退出。
    Acquired,
    /// 已有 GUI 在运行，已请求它把窗口带到前台；当前进程应直接退出。
    WokenExistingGui,
    /// 已有 `dacite` 在运行，但当前是 CLI 或对方不是 GUI。
    AlreadyRunning,
}

type Handler = Arc<dyn Fn() + Send + Sync>;

/// 唤醒请求到达时由 GUI 注册的回调；回调注册前到达的请求先记下来，注册后立即补发一次。
#[derive(Default)]
struct ActivationState {
    inner: Mutex<ActivationInner>,
}

#[derive(Default)]
struct ActivationInner {
    handler: Option<Handler>,
    pending: bool,
}

impl ActivationState {
    fn set_handler(&self, handler: Handler) {
        let call_now = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            inner.handler = Some(Arc::clone(&handler));
            std::mem::take(&mut inner.pending)
        };
        if call_now {
            handler();
        }
    }

    fn notify(&self) {
        let handler = {
            let mut inner = self.inner.lock().unwrap_or_else(|error| error.into_inner());
            match &inner.handler {
                Some(handler) => Some(Arc::clone(handler)),
                None => {
                    inner.pending = true;
                    None
                }
            }
        };
        if let Some(handler) = handler {
            handler();
        }
    }
}

static HELD: Mutex<Option<std::fs::File>> = Mutex::new(None);
static ACTIVATION: OnceLock<Arc<ActivationState>> = OnceLock::new();

/// 尝试取得单实例锁；拿不到时按当前身份决定报错还是唤醒已有 GUI。
pub fn acquire(role: Role) -> Result<AcquireOutcome> {
    let config_dir = config_dir();
    let lock_path = config_dir.join("dacite.lock");
    let Some(file) =
        try_lock_file(&lock_path).with_context(|| format!("无法锁定 {}", lock_path.display()))?
    else {
        return Ok(match role {
            Role::Gui if wake_existing_gui() => AcquireOutcome::WokenExistingGui,
            _ => AcquireOutcome::AlreadyRunning,
        });
    };
    *HELD.lock().unwrap_or_else(|error| error.into_inner()) = Some(file);
    if role == Role::Gui {
        let state = Arc::new(ActivationState::default());
        let _ = ACTIVATION.set(Arc::clone(&state));
        spawn_listener(endpoint_for(&config_dir), state).context("无法启动 GUI 唤醒端点")?;
    }
    Ok(AcquireOutcome::Acquired)
}

/// 注册 GUI 窗口被唤醒时要执行的回调；若请求已经先到，立即补发。
pub fn set_activate_handler(handler: impl Fn() + Send + Sync + 'static) {
    if let Some(state) = ACTIVATION.get() {
        state.set_handler(Arc::new(handler));
    }
}

fn config_dir() -> PathBuf {
    Config::path()
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 尝试对 `path` 加独占锁；锁被其他进程 / 句柄占用时返回 `None`。
fn try_lock_file(path: &Path) -> std::io::Result<Option<std::fs::File>> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let file = options.open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

#[cfg(unix)]
type Endpoint = PathBuf;
#[cfg(windows)]
type Endpoint = String;

#[cfg(unix)]
fn endpoint_for(config_dir: &Path) -> Endpoint {
    config_dir.join("dacite.sock")
}

#[cfg(windows)]
fn endpoint_for(config_dir: &Path) -> Endpoint {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    config_dir.hash(&mut hasher);
    format!(r"\\.\pipe\dacite-{:016x}", hasher.finish())
}

fn spawn_listener(endpoint: Endpoint, state: Arc<ActivationState>) -> std::io::Result<()> {
    let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("dacite-app-lock".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready_tx.send(Err(error));
                    return;
                }
            };
            runtime.block_on(serve(endpoint, state, ready_tx));
        })?;
    ready_rx
        .recv()
        .map_err(|_| std::io::Error::other("唤醒监听线程提前退出"))?
}

async fn read_activate<S>(stream: &mut S) -> bool
where
    S: tokio::io::AsyncRead + Unpin,
{
    use tokio::io::AsyncReadExt;

    let mut buf = Vec::new();
    let mut limited = stream.take(64);
    matches!(
        tokio::time::timeout(Duration::from_secs(1), limited.read_to_end(&mut buf)).await,
        Ok(Ok(_))
    ) && buf == b"activate\n"
}

#[cfg(unix)]
async fn serve(
    endpoint: Endpoint,
    state: Arc<ActivationState>,
    ready: std::sync::mpsc::SyncSender<std::io::Result<()>>,
) {
    use std::os::unix::fs::PermissionsExt;

    let _ = std::fs::remove_file(&endpoint);
    let listener = match tokio::net::UnixListener::bind(&endpoint) {
        Ok(listener) => listener,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    if let Err(error) = std::fs::set_permissions(&endpoint, std::fs::Permissions::from_mode(0o600))
    {
        let _ = ready.send(Err(error));
        return;
    }
    let _ = ready.send(Ok(()));
    loop {
        let Ok((mut stream, _)) = listener.accept().await else {
            return;
        };
        if read_activate(&mut stream).await {
            state.notify();
        }
    }
}

#[cfg(windows)]
async fn serve(
    endpoint: Endpoint,
    state: Arc<ActivationState>,
    ready: std::sync::mpsc::SyncSender<std::io::Result<()>>,
) {
    let mut ready = Some(ready);
    loop {
        let mut server =
            match tokio::net::windows::named_pipe::ServerOptions::new().create(&endpoint) {
                Ok(server) => server,
                Err(error) => {
                    if let Some(ready) = ready.take() {
                        let _ = ready.send(Err(error));
                    }
                    return;
                }
            };
        if let Some(ready) = ready.take() {
            let _ = ready.send(Ok(()));
        }
        if server.connect().await.is_ok() && read_activate(&mut server).await {
            state.notify();
        }
    }
}

/// 连接已有 GUI 的本地唤醒端点；已有 GUI 可能刚拿到锁还没开始监听，短暂重试几次。
fn wake_existing_gui() -> bool {
    let endpoint = endpoint_for(&config_dir());
    for attempt in 0..20 {
        if send_activate(&endpoint) {
            return true;
        }
        if attempt < 19 {
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    false
}

#[cfg(unix)]
fn send_activate(endpoint: &Endpoint) -> bool {
    use std::io::Write;

    let Ok(mut stream) = std::os::unix::net::UnixStream::connect(endpoint) else {
        return false;
    };
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    stream.write_all(b"activate\n").is_ok()
}

#[cfg(windows)]
fn send_activate(endpoint: &Endpoint) -> bool {
    use tokio::io::AsyncWriteExt;

    let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    else {
        return false;
    };
    runtime.block_on(async {
        let Ok(mut client) = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)
        else {
            return false;
        };
        matches!(
            tokio::time::timeout(Duration::from_secs(1), client.write_all(b"activate\n")).await,
            Ok(Ok(()))
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(label: &str) -> PathBuf {
        let id = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("dmcl-app-lock-{label}-{}-{id}", std::process::id()))
    }

    #[test]
    fn lock_excludes_second_holder_until_released() {
        let dir = temp_dir("lock");
        let path = dir.join("dacite.lock");
        let first = try_lock_file(&path).unwrap();
        assert!(first.is_some());
        assert!(try_lock_file(&path).unwrap().is_none());
        drop(first);
        assert!(try_lock_file(&path).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn lock_restricts_created_config_dir_and_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = temp_dir("permissions");
        let path = dir.join("dacite.lock");
        let lock = try_lock_file(&path).unwrap().unwrap();
        let dir_mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        let file_mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
        drop(lock);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn listener_startup_failure_is_reported() {
        let endpoint = temp_dir("bind-failure").join("missing").join("dacite.sock");
        let error = spawn_listener(endpoint, Arc::new(ActivationState::default())).unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn activation_before_handler_is_delivered_once() {
        let state = ActivationState::default();
        state.notify();
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        state.set_handler(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        state.notify();
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn listener_delivers_wake_request() {
        let dir = temp_dir("listener");
        std::fs::create_dir_all(&dir).unwrap();
        let endpoint = endpoint_for(&dir);
        let state = Arc::new(ActivationState::default());
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&calls);
        state.set_handler(Arc::new(move || {
            counter.fetch_add(1, Ordering::SeqCst);
        }));
        spawn_listener(endpoint.clone(), Arc::clone(&state)).unwrap();

        let mut sent = false;
        for _ in 0..40 {
            if send_activate(&endpoint) {
                sent = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(sent);
        let mut called = false;
        for _ in 0..40 {
            if calls.load(Ordering::SeqCst) > 0 {
                called = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(called);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
