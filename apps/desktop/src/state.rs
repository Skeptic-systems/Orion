//! Shared state. Playback runs on background threads and the interface on its
//! own, so state sits in [`Store`]s that both may read; changing one asks the
//! windows to draw again.

use gpui::App;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, OnceLock, RwLock, RwLockReadGuard};

type UiJob = Box<dyn FnOnce(&mut App) + Send>;

static UI: OnceLock<async_channel::Sender<UiJob>> = OnceLock::new();
static REFRESH_PENDING: AtomicBool = AtomicBool::new(false);

/// Starts carrying out what [`on_ui`] is given. Call once, on the UI thread.
pub fn attach_ui(cx: &mut App) {
    let (sender, jobs) = async_channel::unbounded::<UiJob>();
    let _ = UI.set(sender);
    cx.spawn(async move |cx| {
        while let Ok(job) = jobs.recv().await {
            cx.update(job);
        }
    })
    .detach();
}

/// Runs `job` on the UI thread, from any thread.
pub fn on_ui(job: impl FnOnce(&mut App) + Send + 'static) {
    if let Some(ui) = UI.get() {
        let _ = ui.try_send(Box::new(job));
    }
}

/// Draws all windows again. Many calls before the next frame become one.
pub fn refresh() {
    if UI.get().is_some() && !REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        on_ui(|cx| {
            REFRESH_PENDING.store(false, Ordering::Release);
            cx.refresh_windows();
        });
    }
}

pub struct Store<T: 'static>(LazyLock<RwLock<T>>);

impl<T: Send + Sync + 'static> Store<T> {
    pub const fn new(init: fn() -> RwLock<T>) -> Self {
        Self(LazyLock::new(init))
    }

    /// Keep the guard short-lived: holding it while calling [`Store::update`]
    /// deadlocks.
    pub fn read(&self) -> RwLockReadGuard<'_, T> {
        self.0
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// For the audio callback, which must never wait.
    pub fn try_read(&self) -> std::sync::TryLockResult<RwLockReadGuard<'_, T>> {
        self.0.try_read()
    }

    #[cfg_attr(debug_assertions, track_caller)]
    pub fn update<R>(&self, change: impl FnOnce(&mut T) -> R) -> R {
        let result = self.update_quietly(change);
        refresh();
        result
    }

    /// Names the caller when a guard is never given back, which would
    /// otherwise freeze the app without a word.
    #[cfg(debug_assertions)]
    #[track_caller]
    fn expect_free(&self) {
        let since = std::time::Instant::now();
        while matches!(self.0.try_write(), Err(std::sync::TryLockError::WouldBlock)) {
            assert!(
                since.elapsed().as_secs() < 3,
                "a guard of this store is held for good"
            );
            std::thread::yield_now();
        }
    }

    /// For state no window shows.
    #[cfg_attr(debug_assertions, track_caller)]
    pub fn update_quietly<R>(&self, change: impl FnOnce(&mut T) -> R) -> R {
        #[cfg(debug_assertions)]
        self.expect_free();
        change(
            &mut self
                .0
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        )
    }
}

impl<T: Clone + Send + Sync + 'static> Store<T> {
    pub fn get(&self) -> T {
        self.read().clone()
    }

    #[cfg_attr(debug_assertions, track_caller)]
    pub fn set(&self, value: T) {
        self.update(|current| *current = value);
    }
}

/// `store!(NAME: Type)`, starting from the type's default, or
/// `store!(NAME: Type = value)`.
#[macro_export]
macro_rules! store {
    ($vis:vis $name:ident : $ty:ty) => {
        $crate::store!($vis $name: $ty = <$ty as Default>::default());
    };
    ($vis:vis $name:ident : $ty:ty = $init:expr) => {
        $vis static $name: $crate::state::Store<$ty> =
            $crate::state::Store::new(|| std::sync::RwLock::new($init));
    };
}
