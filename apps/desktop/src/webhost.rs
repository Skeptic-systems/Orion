//! The few things that only work in a browser engine: Spotify's Web Playback
//! SDK (its audio is Widevine-encrypted), YouTube's embedded music videos, and
//! the YouTube and SoundCloud sign-in pages.
//!
//! They run on a thread of their own with its own message loop, so nothing a
//! page does can hold up the interface. Only Windows has a system web engine
//! that can decrypt Spotify's audio; elsewhere [`available`] is false and the
//! app falls back to controlling other Spotify devices.

/// Where the music video shows, in physical pixels of the window's client area.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoPlacement {
    /// The app window the video sits behind.
    pub window: isize,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[cfg(windows)]
pub use imp::*;

#[cfg(not(windows))]
pub use stub::*;

#[cfg(not(windows))]
mod stub {
    use super::VideoPlacement;
    use crate::host::Cookie;

    pub fn available() -> bool {
        false
    }
    pub fn start() {}
    pub fn login_is_open(_: &str) -> bool {
        false
    }
    pub async fn open_login(
        _: &'static str,
        _: &'static str,
        _: &'static str,
    ) -> Result<(), String> {
        Err("Signing in inside Orion is only available on Windows".into())
    }
    pub fn focus_login(_: &str) {}
    pub fn close_login(_: &str) {}
    pub fn cookies(_: Option<String>) -> Result<Vec<Cookie>, String> {
        Ok(Vec::new())
    }
    pub fn delete_cookie(_: Cookie) -> Result<(), String> {
        Ok(())
    }
    pub fn player_script(_: String) {}
    pub fn open_video() {}
    pub fn close_video() {}
    pub fn video_script(_: String) {}
    pub fn place_video(_: Option<VideoPlacement>) {}
}

#[cfg(windows)]
mod imp {
    use super::VideoPlacement;
    use crate::host::{self, AppHandle, Cookie};
    use raw_window_handle::{
        HandleError, HasWindowHandle, RawWindowHandle, Win32WindowHandle, WindowHandle,
    };
    use std::borrow::Cow;
    use std::cell::{Cell, RefCell};
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::num::NonZeroIsize;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{LazyLock, Mutex, mpsc};
    use std::time::Duration;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
    use windows::Win32::Graphics::Gdi::{BLACK_BRUSH, ClientToScreen, GetStockObject, HBRUSH};
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, w};
    use wry::{
        Rect, WebContext, WebView, WebViewBuilder,
        dpi::{PhysicalPosition, PhysicalSize},
        http::{Request, Response},
    };

    const WAKE: u32 = WM_APP + 1;
    const FOLLOW_TIMER: usize = 1;
    const FOLLOW_MS: u32 = 16;
    /// Off every screen: the pages here are heard, not seen.
    const NOWHERE: i32 = -32000;
    const ANSWER_TIMEOUT: Duration = Duration::from_secs(10);
    /// An Orion that just closed may still hold the browser's profile.
    const START_TRIES: u32 = 10;
    const START_RETRY: Duration = Duration::from_secs(1);
    const PLAYER_PAGE: &str = include_str!("../assets/web/player.html");
    const VIDEO_PAGE: &str = include_str!("../assets/web/video.html");

    type Job = Box<dyn FnOnce() + Send>;

    static JOBS: Mutex<VecDeque<Job>> = Mutex::new(VecDeque::new());
    static WAKER: AtomicIsize = AtomicIsize::new(0);
    static READY: AtomicBool = AtomicBool::new(false);
    static LOGINS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Default::default);

    struct Page {
        window: HWND,
        view: Rc<WebView>,
    }

    thread_local! {
        static CONTEXT: RefCell<Option<WebContext>> = const { RefCell::new(None) };
        static PLAYER: RefCell<Option<Page>> = const { RefCell::new(None) };
        static VIDEO: RefCell<Option<Page>> = const { RefCell::new(None) };
        static LOGIN_PAGES: RefCell<HashMap<String, Page>> = RefCell::new(HashMap::new());
        static PLACEMENT: Cell<Option<VideoPlacement>> = const { Cell::new(None) };
        static PLACED: Cell<Option<(RECT, bool)>> = const { Cell::new(None) };
    }

    struct Handle(HWND);

    impl HasWindowHandle for Handle {
        fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
            let hwnd = NonZeroIsize::new(self.0.0 as isize).ok_or(HandleError::Unavailable)?;
            let raw = RawWindowHandle::Win32(Win32WindowHandle::new(hwnd));
            // SAFETY: the window outlives the web view built on it; both are
            // dropped together in `close`.
            Ok(unsafe { WindowHandle::borrow_raw(raw) })
        }
    }

    pub fn available() -> bool {
        READY.load(Ordering::Acquire)
    }

    /// Queues work for the web thread.
    fn post(job: impl FnOnce() + Send + 'static) {
        if let Ok(mut jobs) = JOBS.lock() {
            jobs.push_back(Box::new(job));
        }
        let waker = WAKER.load(Ordering::Acquire);
        if waker != 0 {
            // SAFETY: posting to a window of our own; a stale handle only fails.
            unsafe {
                let _ = PostMessageW(Some(HWND(waker as *mut _)), WAKE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Runs `work` on the web thread and waits. Never call it from the
    /// interface thread: reading cookies takes a round trip to the browser.
    fn ask<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let (answer, result) = mpsc::channel();
        post(move || {
            let _ = answer.send(work());
        });
        result
            .recv_timeout(ANSWER_TIMEOUT)
            .map_err(|_| "The web page did not answer".to_string())?
    }

    fn drain() {
        loop {
            let job = JOBS.lock().ok().and_then(|mut jobs| jobs.pop_front());
            let Some(job) = job else { break };
            job();
        }
    }

    pub fn start() {
        let spawned = std::thread::Builder::new()
            .name("orion-web".into())
            .spawn(|| {
                if let Err(error) = run() {
                    crate::backend::debug::write_log(
                        "web",
                        &format!("web engine unavailable: {error}"),
                    );
                    host::emit(
                        "web-player",
                        serde_json::json!({
                            "type": "failed", "run": 0, "message": error,
                        }),
                    );
                }
            });
        if let Err(error) = spawned {
            crate::backend::debug::write_log("web", &format!("no web thread: {error}"));
        }
    }

    fn run() -> Result<(), String> {
        // SAFETY: plain Win32 window setup and message loop on this thread.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            for (name, procedure) in [
                (w!("OrionWebWaker"), waker_proc as WindowProc),
                (w!("OrionWebPage"), page_proc as WindowProc),
            ] {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance.into(),
                    lpszClassName: name,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    // 32512 is the icon resource the executable carries.
                    hIcon: LoadIconW(Some(instance.into()), PCWSTR(32512 as *const u16))
                        .unwrap_or_default(),
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    ..Default::default()
                });
            }
            let waker = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("OrionWebWaker"),
                PCWSTR::null(),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())?;

            let profile = AppHandle.path().app_cache_dir()?;
            CONTEXT.with(|context| *context.borrow_mut() = Some(WebContext::new(Some(profile))));

            let window = hidden_window()?;
            let mut tries = 1;
            let view = loop {
                match build_page(window, "player", PLAYER_PAGE, "web-player") {
                    Err(error) if tries < START_TRIES => {
                        log::warn!("the web engine did not start: {error}");
                        tries += 1;
                        std::thread::sleep(START_RETRY);
                    }
                    built => break built?,
                }
            };
            PLAYER.with(|player| *player.borrow_mut() = Some(Page { window, view }));
            READY.store(true, Ordering::Release);
            WAKER.store(waker.0 as isize, Ordering::Release);
            drain();

            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Ok(())
    }

    type WindowProc = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

    unsafe extern "system" fn waker_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        match message {
            WAKE => drain(),
            WM_TIMER if wparam.0 == FOLLOW_TIMER => follow_window(),
            // SAFETY: forwarding an unhandled message unchanged.
            _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
        LRESULT(0)
    }

    unsafe extern "system" fn page_proc(
        window: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if message == WM_CLOSE {
            let closed = LOGIN_PAGES.with(|pages| {
                let mut pages = pages.borrow_mut();
                let label = pages
                    .iter()
                    .find(|(_, page)| page.window == window)
                    .map(|(label, _)| label.clone())?;
                pages.remove(&label).map(|page| (label, page))
            });
            if let Some((label, page)) = closed {
                forget_login(&label);
                close(page);
            }
            return LRESULT(0);
        }
        // SAFETY: forwarding an unhandled message unchanged.
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    fn create_window(
        style: WINDOW_STYLE,
        extended: WINDOW_EX_STYLE,
        title: &str,
        rect: RECT,
    ) -> Result<HWND, String> {
        // SAFETY: the class was registered in `run`, on this same thread.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            CreateWindowExW(
                extended,
                w!("OrionWebPage"),
                &HSTRING::from(title),
                style,
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())
        }
    }

    /// Shown, but off screen: Chromium throttles the page of a hidden window.
    fn hidden_window() -> Result<HWND, String> {
        let window = create_window(
            WS_POPUP | WS_CLIPCHILDREN,
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
            "Orion",
            RECT {
                left: NOWHERE,
                top: NOWHERE,
                right: NOWHERE + 320,
                bottom: NOWHERE + 180,
            },
        )?;
        // SAFETY: a window this thread just created.
        unsafe {
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        }
        Ok(window)
    }

    fn with_context<T>(
        work: impl FnOnce(&mut WebContext) -> Result<T, String>,
    ) -> Result<T, String> {
        // Taken out while in use: building a view pumps messages, and a job
        // that arrives meanwhile must not find the cell borrowed.
        let mut context = CONTEXT
            .with(|context| context.borrow_mut().take())
            .ok_or("The web engine is busy")?;
        let result = work(&mut context);
        CONTEXT.with(|cell| *cell.borrow_mut() = Some(context));
        result
    }

    fn build_page(
        window: HWND,
        name: &'static str,
        html: &'static str,
        event: &'static str,
    ) -> Result<Rc<WebView>, String> {
        with_context(|context| {
            WebViewBuilder::new_with_web_context(context)
                .with_custom_protocol(name.into(), move |_, _: Request<Vec<u8>>| {
                    Response::builder()
                        .header("Content-Type", "text/html; charset=utf-8")
                        .body(Cow::Borrowed(html.as_bytes()))
                        .unwrap_or_default()
                })
                .with_url(format!("{name}://localhost/"))
                .with_autoplay(true)
                .with_ipc_handler(move |message: Request<String>| {
                    if let Ok(payload) = serde_json::from_str::<serde_json::Value>(message.body()) {
                        host::emit(event, payload);
                    }
                })
                .build(&Handle(window))
                .map(Rc::new)
                .map_err(|e| e.to_string())
        })
    }

    fn close(page: Page) {
        drop(page.view);
        // SAFETY: a window of this thread, no longer referenced.
        unsafe {
            let _ = DestroyWindow(page.window);
        }
    }

    fn player_view() -> Result<Rc<WebView>, String> {
        PLAYER
            .with(|player| player.borrow().as_ref().map(|page| page.view.clone()))
            .ok_or_else(|| "The web page is not ready".into())
    }

    pub fn player_script(script: String) {
        post(move || {
            if let Ok(view) = player_view() {
                let _ = view.evaluate_script(&script);
            }
        });
    }

    pub fn cookies(url: Option<String>) -> Result<Vec<Cookie>, String> {
        ask(move || {
            let view = player_view()?;
            let found = match url {
                Some(url) => view.cookies_for_url(&url),
                None => view.cookies(),
            };
            Ok(found
                .map_err(|e| e.to_string())?
                .into_iter()
                .map(|cookie| Cookie {
                    name: cookie.name().into(),
                    value: cookie.value().into(),
                    domain: cookie.domain().map(Into::into),
                    path: cookie.path().map(Into::into),
                    secure: cookie.secure(),
                    expires: cookie.expires_datetime().map(|at| at.unix_timestamp()),
                })
                .collect())
        })
    }

    pub fn delete_cookie(cookie: Cookie) -> Result<(), String> {
        ask(move || {
            let mut target = wry::cookie::Cookie::new(cookie.name, cookie.value);
            if let Some(domain) = cookie.domain {
                target.set_domain(domain);
            }
            if let Some(path) = cookie.path {
                target.set_path(path);
            }
            player_view()?
                .delete_cookie(&target)
                .map_err(|e| e.to_string())
        })
    }

    pub fn login_is_open(label: &str) -> bool {
        LOGINS.lock().is_ok_and(|logins| logins.contains(label))
    }

    fn forget_login(label: &str) {
        if let Ok(mut logins) = LOGINS.lock() {
            logins.remove(label);
        }
    }

    pub async fn open_login(
        label: &'static str,
        title: &'static str,
        url: &'static str,
    ) -> Result<(), String> {
        if let Ok(mut logins) = LOGINS.lock() {
            logins.insert(label.into());
        }
        let opened = tokio::task::spawn_blocking(move || {
            ask(move || {
                // SAFETY: plain metric queries.
                let (width, height, screen_w, screen_h) = unsafe {
                    let scale =
                        windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(SM_CXSMICON)
                            .max(16) as f32
                            / 16.0;
                    (
                        (480.0 * scale) as i32,
                        (720.0 * scale) as i32,
                        GetSystemMetrics(SM_CXSCREEN),
                        GetSystemMetrics(SM_CYSCREEN),
                    )
                };
                let (left, top) = ((screen_w - width) / 2, ((screen_h - height) / 2).max(0));
                let window = create_window(
                    WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                    WS_EX_APPWINDOW,
                    title,
                    RECT {
                        left,
                        top,
                        right: left + width,
                        bottom: top + height,
                    },
                )?;
                let view = with_context(|context| {
                    WebViewBuilder::new_with_web_context(context)
                        .with_url(url)
                        .with_autoplay(true)
                        .build(&Handle(window))
                        .map(Rc::new)
                        .map_err(|e| e.to_string())
                })?;
                LOGIN_PAGES.with(|pages| {
                    pages
                        .borrow_mut()
                        .insert(label.into(), Page { window, view })
                });
                // SAFETY: a window this thread just created.
                unsafe {
                    let _ = ShowWindow(window, SW_SHOW);
                    let _ = SetForegroundWindow(window);
                }
                Ok(())
            })
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|result| result);
        if opened.is_err() {
            forget_login(label);
        }
        opened
    }

    pub fn focus_login(label: &str) {
        let label = label.to_string();
        post(move || {
            LOGIN_PAGES.with(|pages| {
                if let Some(page) = pages.borrow().get(&label) {
                    // SAFETY: a window of this thread.
                    unsafe {
                        let _ = SetForegroundWindow(page.window);
                    }
                }
            });
        });
    }

    pub fn close_login(label: &str) {
        let label = label.to_string();
        post(move || {
            let page = LOGIN_PAGES.with(|pages| pages.borrow_mut().remove(&label));
            forget_login(&label);
            if let Some(page) = page {
                close(page);
            }
        });
    }

    pub fn open_video() {
        post(|| {
            if VIDEO.with(|video| video.borrow().is_some()) {
                return;
            }
            let built = hidden_window().and_then(|window| {
                build_page(window, "video", VIDEO_PAGE, "web-video")
                    .map(|view| Page { window, view })
            });
            match built {
                Ok(page) => VIDEO.with(|video| *video.borrow_mut() = Some(page)),
                Err(error) => crate::backend::debug::write_log("video", &error),
            }
        });
    }

    /// Closing is what frees YouTube's player; hiding would keep it running.
    pub fn close_video() {
        post(|| {
            set_following(false);
            PLACEMENT.set(None);
            PLACED.set(None);
            if let Some(page) = VIDEO.with(|video| video.borrow_mut().take()) {
                close(page);
            }
        });
    }

    pub fn video_script(script: String) {
        post(move || {
            let view = VIDEO.with(|video| video.borrow().as_ref().map(|page| page.view.clone()));
            if let Some(view) = view {
                let _ = view.evaluate_script(&script);
            }
        });
    }

    /// Puts the video behind a transparent part of the app window. The window
    /// is another thread's, so its position is followed rather than owned.
    pub fn place_video(placement: Option<VideoPlacement>) {
        post(move || {
            PLACEMENT.set(placement);
            set_following(placement.is_some());
            follow_window();
        });
    }

    fn set_following(on: bool) {
        let waker = HWND(WAKER.load(Ordering::Acquire) as *mut _);
        // SAFETY: a timer on this thread's own message window.
        unsafe {
            if on {
                SetTimer(Some(waker), FOLLOW_TIMER, FOLLOW_MS, None);
            } else {
                let _ = KillTimer(Some(waker), FOLLOW_TIMER);
            }
        }
    }

    fn follow_window() {
        let page = VIDEO.with(|video| {
            video
                .borrow()
                .as_ref()
                .map(|page| (page.window, page.view.clone()))
        });
        let Some((window, view)) = page else { return };
        let target = PLACEMENT.get();
        // SAFETY: queries on the app's window and moves of this thread's own.
        unsafe {
            let shown = target.filter(|target| {
                let app = HWND(target.window as *mut _);
                IsWindowVisible(app).as_bool() && !IsIconic(app).as_bool()
            });
            let Some(target) = shown else {
                if PLACED.replace(None).is_some() {
                    let _ = SetWindowPos(
                        window,
                        None,
                        NOWHERE,
                        NOWHERE,
                        0,
                        0,
                        SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                return;
            };
            let app = HWND(target.window as *mut _);
            let mut origin = POINT {
                x: target.x,
                y: target.y,
            };
            let _ = ClientToScreen(app, &mut origin);
            let rect = RECT {
                left: origin.x,
                top: origin.y,
                right: origin.x + target.width.max(1),
                bottom: origin.y + target.height.max(1),
            };
            let topmost = GetWindowLongPtrW(app, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
            let directly_behind = GetWindow(app, GW_HWNDNEXT).is_ok_and(|next| next == window);
            let before = PLACED.get();
            if directly_behind && before == Some((rect, topmost)) {
                return;
            }
            let _ = SetWindowPos(
                window,
                Some(app),
                rect.left,
                rect.top,
                rect.right - rect.left,
                rect.bottom - rect.top,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            );
            let size = |r: RECT| (r.right - r.left, r.bottom - r.top);
            if before.map(|(r, _)| size(r)) != Some(size(rect)) {
                let (width, height) = size(rect);
                let _ = view.set_bounds(Rect {
                    position: PhysicalPosition::new(0, 0).into(),
                    size: PhysicalSize::new(width as u32, height as u32).into(),
                });
            }
            PLACED.set(Some((rect, topmost)));
        }
    }
}
