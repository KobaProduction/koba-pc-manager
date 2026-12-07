use std::{
    cell::Cell,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, OwnedHandle},
        process::CommandExt,
    },
    path::{Path, PathBuf},
    process::Command,
    ptr,
};

use koba_domain::{RuntimeHealth, preferences::LanguagePreference};
use koba_local_ipc::{
    Observer, ViewState, installed::InstalledRuntime, preferences::PreferenceObserver,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::CreateMutexW},
    UI::{
        HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
        Shell::{
            NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
            NIN_SELECT, NINF_KEY, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, NOTIFYICONIDENTIFIER,
            Shell_NotifyIconGetRect, Shell_NotifyIconW,
        },
        WindowsAndMessaging::{
            AppendMenuW, CREATESTRUCTW, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
            DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, FindWindowW, GWLP_USERDATA,
            GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongPtrW, HICON, IMAGE_ICON,
            LR_LOADFROMFILE, LoadImageW, MF_SEPARATOR, MF_STRING, MSG, PostMessageW,
            PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SM_CXSMICON, SM_CYSMICON,
            SetForegroundWindow, SetWindowLongPtrW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
            TrackPopupMenu, TranslateMessage, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
            WM_ENDSESSION, WM_LBUTTONUP, WM_NCCREATE, WM_NULL, WM_QUERYENDSESSION, WM_RBUTTONUP,
            WNDCLASSW, WS_OVERLAPPEDWINDOW,
        },
    },
};

use crate::windows_dashboard::{Host as DashboardHost, Intent};

const TRAY_EVENT: u32 = WM_APP + 1;
const SHOW_DASHBOARD: u32 = WM_APP + 2;
pub(crate) const RESTART_FINISHED: u32 = WM_APP + 3;
const ICON_ID: u32 = 1;
const KEY_SELECT: u32 = NIN_SELECT | NINF_KEY;
const TRAY_CLASS: &str = "KobaPcManagerTray";
const OPEN_MANAGER: usize = 1;
const QUIT: usize = 2;
const RESTART: usize = 3;
pub(crate) const NO_CONSOLE: u32 = 0x0800_0000;

pub fn run(show_dashboard: bool) -> io::Result<()> {
    enable_per_monitor_coordinates();
    let runtime = InstalledRuntime::locate()?;
    let Some(_instance) = single_instance(&runtime.session_endpoint)? else {
        if show_dashboard {
            notify_dashboard()?;
        }
        return Ok(());
    };
    let icon = Icon::load(&runtime.bin.join("app-icon.ico"))?;
    let preferences = runtime
        .preferences()
        .ok()
        .and_then(|preferences| preferences.observe(|| {}).ok());
    let manager = runtime.bin.join("koba-manager.exe");
    let state = State {
        dashboard: DashboardHost::start(manager.clone())?,
        manager,
        icon,
        taskbar_created: taskbar_message()?,
        packed_events: Cell::new(false),
        preferences,
        health: runtime
            .session()
            .ok()
            .and_then(|session| session.observe(|| {}).ok()),
        restarting: Cell::new(false),
        russian_system: sys_locale::get_locale().is_some_and(|locale| {
            locale
                .split(['-', '_'])
                .next()
                .is_some_and(|language| language.eq_ignore_ascii_case("ru"))
        }),
    };
    let window = create_window(&state)?;
    // At sign-in the notification area may still be starting. Keep the top-level
    // window alive so Explorer's TaskbarCreated broadcast can register the icon.
    state.add_icon(window);
    if show_dashboard {
        state
            .dashboard
            .request(Intent::Show(icon_bounds(window, None)));
    }
    let completion = message_loop();
    destroy(window);
    completion
}

#[allow(unsafe_code)]
fn enable_per_monitor_coordinates() {
    // The Shell anchor and the Manager window need the same physical coordinate space.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

struct Icon(HICON);

impl Icon {
    #[allow(unsafe_code)]
    fn load(path: &Path) -> io::Result<Self> {
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // The installer carries the approved multiresolution icon in the bin directory.
        let icon = unsafe {
            LoadImageW(
                ptr::null_mut(),
                name.as_ptr(),
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_LOADFROMFILE,
            )
        };
        if icon.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(Self(icon as HICON))
    }
}

impl Drop for Icon {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // LoadImageW supplied an owned, nonshared icon.
        unsafe { DestroyIcon(self.0) };
    }
}

struct State {
    manager: PathBuf,
    icon: Icon,
    taskbar_created: u32,
    packed_events: Cell<bool>,
    dashboard: DashboardHost,
    preferences: Option<PreferenceObserver>,
    health: Option<Observer>,
    restarting: Cell<bool>,
    russian_system: bool,
}

impl State {
    #[allow(unsafe_code)]
    fn add_icon(&self, window: HWND) {
        let mut data = icon_data(window);
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        data.uCallbackMessage = TRAY_EVENT;
        data.hIcon = self.icon.0;
        for (destination, unit) in data.szTip.iter_mut().zip("Koba PC Manager".encode_utf16()) {
            *destination = unit;
        }
        // Explorer copies this icon and tooltip out of the initialized packet.
        if unsafe { Shell_NotifyIconW(NIM_ADD, &data) } == 0 {
            return;
        }
        data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        self.packed_events
            .set(unsafe { Shell_NotifyIconW(NIM_SETVERSION, &data) } != 0);
    }

    fn open_manager(&self) {
        let _ = Command::new(&self.manager)
            .creation_flags(NO_CONSOLE)
            .spawn();
    }

    fn russian(&self) -> bool {
        let language = self
            .preferences
            .as_ref()
            .and_then(|prefs| prefs.current().snapshot)
            .map_or(LanguagePreference::System, |state| state.language);
        match language {
            LanguagePreference::Russian => true,
            LanguagePreference::English => false,
            LanguagePreference::System => self.russian_system,
        }
    }

    #[allow(unsafe_code)]
    fn show_menu(&self, window: HWND, cursor: POINT) {
        use windows_sys::Win32::UI::WindowsAndMessaging::MF_GRAYED;
        let (open, restart, quit) = if self.russian() {
            (
                "Открыть Koba PC Manager",
                "Перезапустить фоновые компоненты",
                "Закрыть значок в трее",
            )
        } else {
            (
                "Open Koba PC Manager",
                "Restart background components",
                "Quit tray",
            )
        };
        let status = wide(self.status_label());
        let open = wide(open);
        let restart = wide(restart);
        let quit = wide(quit);
        // Track the menu only in response to a tray gesture. It does not own the session.
        let selected = unsafe {
            let menu = CreatePopupMenu();
            if menu.is_null() {
                return;
            }
            AppendMenuW(menu, MF_STRING | MF_GRAYED, 0, status.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, OPEN_MANAGER, open.as_ptr());
            let flags = MF_STRING | if self.restarting.get() { MF_GRAYED } else { 0 };
            AppendMenuW(menu, flags, RESTART, restart.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, ptr::null());
            AppendMenuW(menu, MF_STRING, QUIT, quit.as_ptr());
            SetForegroundWindow(window);
            let selected = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
                cursor.x,
                cursor.y,
                0,
                window,
                ptr::null(),
            );
            DestroyMenu(menu);
            PostMessageW(window, WM_NULL, 0, 0);
            selected as usize
        };
        match selected {
            OPEN_MANAGER => self.open_manager(),
            RESTART => self.restart_background(window),
            QUIT => {
                let _ = unsafe { PostMessageW(window, WM_CLOSE, 0, 0) };
            }
            _ => {}
        }
    }

    fn status_label(&self) -> &'static str {
        let health = self.health.as_ref().map(Observer::current);
        let labels = match health {
            Some(ViewState::Observing {
                health: RuntimeHealth::Ready,
                ..
            }) => ("Background components ready", "Фоновые компоненты работают"),
            Some(ViewState::Observing {
                health: RuntimeHealth::CoreUnavailable,
                ..
            }) => ("Machine service unavailable", "Системная служба недоступна"),
            Some(
                ViewState::Observing {
                    health: RuntimeHealth::VersionMismatch,
                    ..
                }
                | ViewState::Offline(RuntimeHealth::VersionMismatch),
            ) => ("Incompatible components", "Несовместимые компоненты"),
            _ => (
                "Background session unavailable",
                "Фоновая сессия недоступна",
            ),
        };
        if self.russian() { labels.1 } else { labels.0 }
    }

    fn restart_background(&self, window: HWND) {
        if !self.restarting.replace(true)
            && crate::windows_restart::request(
                window,
                self.manager
                    .with_file_name("Koba PC Manager Maintenance.exe"),
            )
            .is_err()
        {
            self.restart_finished(window, false);
        }
    }

    fn restart_finished(&self, window: HWND, succeeded: bool) {
        self.restarting.set(false);
        if !succeeded {
            crate::windows_restart::report_failure(window, self.russian());
        }
    }
}

fn icon_data(window: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TrayAction {
    Dashboard,
    Menu,
}

fn tray_action(packed: bool, wparam: WPARAM, lparam: LPARAM) -> Option<TrayAction> {
    let packet = lparam as u32;
    if packed {
        if packet >> 16 != ICON_ID {
            return None;
        }
        return match packet & 0xffff {
            NIN_SELECT | KEY_SELECT => Some(TrayAction::Dashboard),
            WM_CONTEXTMENU => Some(TrayAction::Menu),
            _ => None,
        };
    }
    match (wparam as u32, packet) {
        (ICON_ID, WM_LBUTTONUP) => Some(TrayAction::Dashboard),
        (ICON_ID, WM_RBUTTONUP) => Some(TrayAction::Menu),
        _ => None,
    }
}

fn message_point(wparam: WPARAM) -> POINT {
    POINT {
        x: wparam as i16 as i32,
        y: (wparam >> 16) as i16 as i32,
    }
}

#[allow(unsafe_code)]
fn icon_bounds(window: HWND, position: Option<POINT>) -> [i32; 4] {
    let identity = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: ICON_ID,
        ..Default::default()
    };
    let mut bounds = RECT::default();
    if unsafe { Shell_NotifyIconGetRect(&identity, &mut bounds) } == 0 {
        return [bounds.left, bounds.top, bounds.right, bounds.bottom];
    }
    let point = position.unwrap_or_else(|| {
        let mut cursor = POINT::default();
        unsafe { GetCursorPos(&mut cursor) };
        cursor
    });
    [
        point.x,
        point.y,
        point.x.saturating_add(1),
        point.y.saturating_add(1),
    ]
}

#[allow(unsafe_code)]
fn notify_dashboard() -> io::Result<()> {
    let class = wide(TRAY_CLASS);
    let window = unsafe { FindWindowW(class.as_ptr(), ptr::null()) };
    if window.is_null() || unsafe { PostMessageW(window, SHOW_DASHBOARD, 0, 0) } == 0 {
        return Err(io::Error::other(
            "the tray window could not receive the dashboard request",
        ));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn destroy(window: HWND) {
    // Both calls apply only to this process's tray window and icon.
    unsafe {
        Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
        DestroyWindow(window);
    }
}

#[allow(unsafe_code)]
fn single_instance(name: &str) -> io::Result<Option<OwnedHandle>> {
    let name = wide(&format!("Local\\{name}.Tray"));
    // The local namespace scopes the mutex to the current desktop session.
    let raw = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let existing = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let mutex = unsafe { OwnedHandle::from_raw_handle(raw) };
    Ok((!existing).then_some(mutex))
}

#[allow(unsafe_code)]
fn taskbar_message() -> io::Result<u32> {
    let name = wide("TaskbarCreated");
    // Explorer broadcasts this registered Windows message after a restart.
    let message = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    if message == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(message)
    }
}

#[allow(unsafe_code)]
fn create_window(state: &State) -> io::Result<HWND> {
    let name = wide(TRAY_CLASS);
    // The hidden window uses State only for the lifetime of the message loop.
    let window = unsafe {
        let instance = GetModuleHandleW(ptr::null());
        let class = WNDCLASSW {
            hInstance: instance,
            lpfnWndProc: Some(procedure),
            lpszClassName: name.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(io::Error::last_os_error());
        }
        CreateWindowExW(
            0,
            name.as_ptr(),
            name.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            instance,
            ptr::from_ref(state).cast(),
        )
    };
    if window.is_null() {
        Err(io::Error::last_os_error())
    } else {
        Ok(window)
    }
}

#[allow(unsafe_code)]
fn message_loop() -> io::Result<()> {
    let mut message = MSG::default();
    // The thread owns the hidden tray callback window.
    loop {
        match unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } {
            0 => return Ok(()),
            -1 => return Err(io::Error::last_os_error()),
            _ => unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            },
        }
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if message == WM_NCCREATE {
        // Windows passes the CREATESTRUCTW containing the State pointer registered above.
        let setup = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, setup.lpCreateParams as isize) };
    }
    if message == WM_DESTROY {
        unsafe {
            Shell_NotifyIconW(NIM_DELETE, &icon_data(window));
            PostQuitMessage(0);
        }
        return 0;
    }
    if message == WM_QUERYENDSESSION {
        return 1;
    }
    if message == WM_ENDSESSION && wparam != 0 {
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const State;
    // State is present after WM_NCCREATE and remains valid until create_window's owner exits.
    if let Some(state) = unsafe { state.as_ref() } {
        if message == SHOW_DASHBOARD {
            state
                .dashboard
                .request(Intent::Show(icon_bounds(window, None)));
            return 0;
        }
        if message == RESTART_FINISHED {
            state.restart_finished(window, wparam != 0);
            return 0;
        }
        if message == TRAY_EVENT {
            let packed = state.packed_events.get();
            if let Some(action) = tray_action(packed, wparam, lparam) {
                let position = packed.then(|| message_point(wparam));
                match action {
                    TrayAction::Dashboard => {
                        state
                            .dashboard
                            .request(Intent::Toggle(icon_bounds(window, position)));
                    }
                    TrayAction::Menu => {
                        state.dashboard.request(Intent::Hide);
                        let [x, y, ..] = icon_bounds(window, position);
                        state.show_menu(window, position.unwrap_or(POINT { x, y }));
                    }
                }
            }
            return 0;
        }
        if message == state.taskbar_created {
            state.add_icon(window);
            return 0;
        }
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain([0]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Run the Win32 integration case on a private desktop with the staged Manager binary.
    #[test]
    #[ignore = "requires a staged Manager and tray on a private Windows desktop"]
    #[allow(unsafe_code)]
    fn native_callback_opens_and_closes_the_popup() -> io::Result<()> {
        use std::time::Instant;
        use windows_sys::Win32::UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{IsWindowVisible, PM_REMOVE, PeekMessageW, SendMessageW},
        };

        enable_per_monitor_coordinates();
        let manager: PathBuf = std::env::var_os("KOBA_TEST_MANAGER")
            .ok_or_else(|| io::Error::other("missing staged Manager"))?
            .into();
        let bin = manager.parent().expect("staged Manager directory");
        let tray = bin.join("koba-tray.exe");
        let runtime = InstalledRuntime::at(bin.to_owned())?;
        let _instance = single_instance(&runtime.session_endpoint)?;
        let state = State {
            dashboard: DashboardHost::start(manager.clone())?,
            manager,
            icon: Icon(ptr::null_mut()),
            taskbar_created: taskbar_message()?,
            packed_events: Cell::new(true),
            preferences: None,
            health: None,
            restarting: Cell::new(false),
            russian_system: false,
        };
        let window = create_window(&state)?;
        let packet = ((ICON_ID << 16) | NIN_SELECT) as LPARAM;
        let activate = |x: i32, y: i32| {
            let point = (y as u16 as usize) << 16 | x as u16 as usize;
            unsafe { SendMessageW(window, TRAY_EVENT, point, packet) };
        };
        let action = || activate(1100, 980);
        let result: io::Result<()> = (|| {
            let mut id = 0;
            wait(|| {
                id = state.dashboard.pid();
                id != 0 && unsafe { IsWindowVisible(popup_window(id)) != 0 }
            })?;
            let popup = popup_window(id);
            assert!(
                !presented(popup),
                "warm popup must be hidden before activation"
            );
            let start = Instant::now();
            let status = Command::new(tray)
                .arg("--open-dashboard")
                .creation_flags(NO_CONSOLE)
                .status()?;
            assert!(status.success(), "background tray request failed: {status}");
            let mut message = MSG::default();
            assert_ne!(
                unsafe {
                    PeekMessageW(
                        &mut message,
                        window,
                        SHOW_DASHBOARD,
                        SHOW_DASHBOARD,
                        PM_REMOVE,
                    )
                },
                0,
                "the running tray did not receive the background request"
            );
            unsafe { DispatchMessageW(&message) };
            wait(|| presented(popup))?;
            eprintln!(
                "Background activation of the warm popup: {} ms",
                start.elapsed().as_millis()
            );
            action();
            wait(|| !presented(popup))?;
            let reopen = Instant::now();
            action();
            wait(|| presented(popup))?;
            eprintln!("Warm reopen: {} ms", reopen.elapsed().as_millis());
            assert_eq!(state.dashboard.pid(), id);
            assert_eq!(popup_window(id), popup);
            if let Ok(other_monitor) = std::env::var("KOBA_TEST_TRAY_MONITOR") {
                let home_dpi = unsafe { GetDpiForWindow(popup) };
                let values = other_monitor
                    .split(',')
                    .map(str::parse)
                    .collect::<Result<Vec<i32>, _>>()
                    .map_err(io::Error::other)?;
                let [x, y, dpi] = values[..] else {
                    return Err(io::Error::other("expected KOBA_TEST_TRAY_MONITOR=x,y,dpi"));
                };
                action();
                wait(|| !presented(popup))?;
                activate(x, y);
                wait(|| presented(popup))?;
                assert_popup_fits(popup, POINT { x, y }, dpi as u32)?;
                assert_eq!(popup_window(id), popup);
                action();
                wait(|| !presented(popup))?;
                action();
                wait(|| presented(popup))?;
                assert_popup_fits(popup, POINT { x: 1100, y: 980 }, home_dpi)?;
            }
            Ok(())
        })();
        let id = state.dashboard.pid();
        destroy(window);
        drop(state);
        result?;
        wait(|| popup_window(id).is_null())
    }

    #[allow(unsafe_code)]
    fn assert_popup_fits(window: HWND, anchor: POINT, dpi: u32) -> io::Result<()> {
        use windows_sys::Win32::{
            Graphics::Gdi::{
                GetMonitorInfoW, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
            },
            UI::{HiDpi::GetDpiForWindow, WindowsAndMessaging::GetWindowRect},
        };
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut rect = RECT::default();
        let actual = unsafe { GetDpiForWindow(window) };
        let monitor = unsafe { MonitorFromPoint(anchor, MONITOR_DEFAULTTONULL) };
        if monitor.is_null()
            || unsafe {
                GetMonitorInfoW(monitor, &mut info) == 0 || GetWindowRect(window, &mut rect) == 0
            }
        {
            return Err(io::Error::other(
                "could not measure the native tray window and target monitor",
            ));
        }
        let work = info.rcWork;
        let expected_width = (420 * dpi as i32 / 96).min(work.right - work.left);
        assert_eq!(actual, dpi, "popup presented on the wrong DPI");
        assert_eq!(
            rect.right - rect.left,
            expected_width,
            "popup rendered with the old monitor's size"
        );
        assert!(
            rect.left >= work.left
                && rect.top >= work.top
                && rect.right <= work.right
                && rect.bottom <= work.bottom,
            "popup overflows the target work area"
        );
        eprintln!(
            "Popup at {dpi} DPI: {} × {} physical pixels",
            rect.right - rect.left,
            rect.bottom - rect.top
        );
        Ok(())
    }

    fn wait(mut predicate: impl FnMut() -> bool) -> io::Result<()> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(8);
        while !predicate() {
            if std::time::Instant::now() >= deadline {
                return Err(io::Error::other(
                    "dashboard did not reach the expected native state",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }
        Ok(())
    }

    #[allow(unsafe_code)]
    fn presented(window: HWND) -> bool {
        use windows_sys::Win32::{
            Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute},
            UI::WindowsAndMessaging::IsWindowVisible,
        };
        let mut cloak = 0_u32;
        unsafe {
            IsWindowVisible(window) != 0
                && (DwmGetWindowAttribute(
                    window,
                    DWMWA_CLOAKED as u32,
                    ptr::from_mut(&mut cloak).cast(),
                    size_of::<u32>() as u32,
                ) < 0
                    || cloak == 0)
        }
    }

    #[allow(unsafe_code)]
    fn popup_window(pid: u32) -> HWND {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            EnumWindows, GetWindowTextW, GetWindowThreadProcessId,
        };
        unsafe extern "system" fn find(window: HWND, data: LPARAM) -> i32 {
            let (pid, found) = unsafe { &mut *(data as *mut (u32, HWND)) };
            let mut owner = 0;
            let mut title = [0_u16; 64];
            unsafe { GetWindowThreadProcessId(window, &mut owner) };
            if *pid == owner {
                let len = unsafe { GetWindowTextW(window, title.as_mut_ptr(), title.len() as i32) };
                if len > 0 && String::from_utf16_lossy(&title[..len as usize]) == "Koba PC Manager"
                {
                    *found = window;
                    return 0;
                }
            }
            1
        }
        let mut search = (pid, ptr::null_mut());
        unsafe { EnumWindows(Some(find), ptr::from_mut(&mut search) as LPARAM) };
        search.1
    }

    #[test]
    fn tray_v4_uses_select_for_clicks_and_keyboard_without_double_toggle() {
        let packet = |event| ((ICON_ID << 16) | event) as LPARAM;
        assert_eq!(
            tray_action(true, 0, packet(NIN_SELECT)),
            Some(TrayAction::Dashboard)
        );
        assert_eq!(
            tray_action(true, 0, packet(KEY_SELECT)),
            Some(TrayAction::Dashboard)
        );
        assert_eq!(
            tray_action(true, 0, packet(WM_CONTEXTMENU)),
            Some(TrayAction::Menu)
        );
        assert_eq!(tray_action(true, 0, packet(WM_LBUTTONUP)), None);
        assert_eq!(tray_action(true, 0, NIN_SELECT as LPARAM), None);
        assert_eq!(
            tray_action(false, ICON_ID as WPARAM, WM_LBUTTONUP as LPARAM),
            Some(TrayAction::Dashboard)
        );
    }
}
