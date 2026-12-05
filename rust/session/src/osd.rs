use std::{
    io, ptr,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use koba_domain::preferences::{OsdMonitor, OsdPosition};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
    Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY,
        MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
    },
    System::{
        Diagnostics::Debug::MessageBeep, LibraryLoader::GetModuleHandleW,
        Threading::GetCurrentThreadId,
    },
    UI::{
        HiDpi::{
            DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, GetDpiForWindow,
            SetThreadDpiAwarenessContext,
        },
        WindowsAndMessaging::{
            CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
            GetMessageW, HTTRANSPARENT, KillTimer, MB_OK, MSG, PM_NOREMOVE, PeekMessageW,
            PostThreadMessageW, RegisterClassW, SW_HIDE, SW_SHOWNOACTIVATE, SWP_NOACTIVATE,
            SWP_NOSIZE, SWP_NOZORDER, SetTimer, SetWindowPos, ShowWindow, TranslateMessage, WM_APP,
            WM_NCHITTEST, WM_QUIT, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
            WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
        },
    },
};

mod appearance;

#[path = "../../../assets/status_symbols.rs"]
mod status_symbols;

use appearance::Painter;
pub(crate) use status_symbols::StatusSymbol;

const DISPLAY: u32 = WM_APP + 3;
const HIDE_TIMER: usize = 1;

#[derive(Clone, Debug)]
pub struct Notice {
    pub items: Vec<NoticeItem>,
    pub position: OsdPosition,
    pub monitor: OsdMonitor,
    pub visible: bool,
    pub sound: bool,
}

#[derive(Clone, Debug)]
pub struct NoticeItem {
    pub text: String,
    pub symbol: StatusSymbol,
}

pub struct Presenter {
    mailbox: Arc<Mutex<Option<Notice>>>,
    thread_id: u32,
}

impl Presenter {
    pub fn start() -> io::Result<Self> {
        let mailbox = Arc::new(Mutex::new(None));
        let state = mailbox.clone();
        let (ready, result) = mpsc::sync_channel(1);
        thread::Builder::new()
            .name("koba-osd".into())
            .spawn(move || {
                run(state, ready);
            })?;
        let thread_id = result
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)??;
        Ok(Self { mailbox, thread_id })
    }

    pub fn present(&self, notice: Notice) {
        if let Ok(mut mailbox) = self.mailbox.lock() {
            *mailbox = Some(notice);
        }
        post(self.thread_id, DISPLAY);
    }
}

impl Drop for Presenter {
    fn drop(&mut self) {
        post(self.thread_id, WM_QUIT);
    }
}

#[allow(unsafe_code)]
fn post(thread: u32, message: u32) {
    // The target is this presenter's owned message loop.
    unsafe { PostThreadMessageW(thread, message, 0, 0) };
}

#[allow(unsafe_code)]
fn run(state: Arc<Mutex<Option<Notice>>>, ready: mpsc::SyncSender<io::Result<u32>>) {
    let (window, painter) = match setup() {
        Ok(resources) => resources,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let mut message = MSG::default();
    // Ensure the queue exists before publishing the native thread ID.
    unsafe { PeekMessageW(&mut message, ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
        while unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } > 0 {
            if message.message == DISPLAY {
                let notice = state.lock().ok().and_then(|mut current| current.take());
                if let Some(notice) = notice {
                    if notice.visible
                        && let Err(error) = show(window, &painter, &notice)
                    {
                        eprintln!("Koba on-screen notification: {error}");
                    }
                    if notice.sound {
                        unsafe { MessageBeep(MB_OK) };
                    }
                }
            } else {
                unsafe {
                    TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
    unsafe { DestroyWindow(window) };
}

#[allow(unsafe_code)]
fn setup() -> io::Result<(HWND, Painter)> {
    // Only the OSD thread uses per-monitor physical coordinates.
    if unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }.is_null()
    {
        return Err(io::Error::last_os_error());
    }
    let painter = Painter::new().map_err(io::Error::other)?;
    Ok((window()?, painter))
}

#[allow(unsafe_code)]
fn window() -> io::Result<HWND> {
    let class: Vec<_> = "KobaPcManagerOsd".encode_utf16().chain([0]).collect();
    // Start hidden. The compositor receives the complete first frame before the show call.
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let properties = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(procedure),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&properties) == 0 {
            return Err(io::Error::last_os_error());
        }
        let window = CreateWindowExW(
            WS_EX_NOACTIVATE | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class.as_ptr(),
            class.as_ptr(),
            WS_POPUP,
            0,
            0,
            1,
            1,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            ptr::null(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(window)
    }
}

#[allow(unsafe_code)]
fn show(window: HWND, painter: &Painter, notice: &Notice) -> io::Result<()> {
    let (monitor, area) = display_target(window, notice.monitor)
        .ok_or_else(|| io::Error::other("no display for notification"))?;
    // Move the hidden window across monitors before reading its DPI, including custom scales.
    if unsafe { MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY) } != monitor {
        unsafe { ShowWindow(window, SW_HIDE) };
        let moved = unsafe {
            SetWindowPos(
                window,
                ptr::null_mut(),
                area.left,
                area.top,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE,
            )
        };
        if moved == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let dpi = unsafe { GetDpiForWindow(window) };
    if dpi == 0 {
        return Err(io::Error::last_os_error());
    }
    let padding = (18.0 * dpi as f32 / 96.0).round() as i32;
    let frame = painter.draw(
        &notice.items,
        dpi,
        (area.right - area.left - 2 * padding).max(1),
    )?;
    frame.present(
        window,
        placement(area, notice.position, frame.size, padding),
    )?;
    unsafe { ShowWindow(window, SW_SHOWNOACTIVATE) };
    if unsafe { SetTimer(window, HIDE_TIMER, 1_500, None) } == 0 {
        unsafe { ShowWindow(window, SW_HIDE) };
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn monitors() -> Vec<u8> {
    let mut ids: Vec<_> = monitor_info()
        .into_iter()
        .map(|(index, _, _)| index)
        .collect();
    ids.sort_unstable();
    ids.dedup();
    ids
}

#[allow(unsafe_code)]
fn display_target(window: HWND, display: OsdMonitor) -> Option<(HMONITOR, RECT)> {
    if let Some(index) = display.0
        && let Some((_, monitor, area)) = monitor_info()
            .into_iter()
            .find(|(candidate, _, _)| *candidate == index)
    {
        return Some((monitor, area));
    }
    let mut cursor = POINT::default();
    // Choose the pointer's display; Windows supplies the primary display when outside a monitor.
    let monitor = unsafe {
        if GetCursorPos(&mut cursor) != 0 {
            MonitorFromPoint(cursor, MONITOR_DEFAULTTOPRIMARY)
        } else {
            MonitorFromWindow(window, MONITOR_DEFAULTTOPRIMARY)
        }
    };
    information(monitor).map(|info| (monitor, info.monitorInfo.rcWork))
}

#[allow(unsafe_code)]
fn monitor_info() -> Vec<(u8, HMONITOR, RECT)> {
    let mut monitors = Vec::new();
    // EnumDisplayMonitors invokes the callback synchronously with a live output vector.
    unsafe {
        EnumDisplayMonitors(
            ptr::null_mut(),
            ptr::null(),
            Some(collect),
            ptr::from_mut(&mut monitors) as LPARAM,
        )
    };
    monitors
}

#[allow(unsafe_code)]
unsafe extern "system" fn collect(monitor: HMONITOR, _: HDC, _: *mut RECT, context: LPARAM) -> i32 {
    if let Some(info) = information(monitor) {
        let length = info
            .szDevice
            .iter()
            .position(|&word| word == 0)
            .unwrap_or(info.szDevice.len());
        let name = String::from_utf16_lossy(&info.szDevice[..length]);
        if let Some(index) = name
            .rsplit_once("DISPLAY")
            .and_then(|(_, index)| index.parse::<u8>().ok())
            .filter(|index| *index != 0)
        {
            unsafe { &mut *(context as *mut Vec<(u8, HMONITOR, RECT)>) }.push((
                index,
                monitor,
                info.monitorInfo.rcWork,
            ));
        }
    }
    1
}

#[allow(unsafe_code)]
fn information(monitor: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // cbSize requests the extended structure with the Windows display name.
    (unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) } != 0).then_some(info)
}

fn placement(area: RECT, position: OsdPosition, size: SIZE, padding: i32) -> POINT {
    let x = [
        area.left + padding,
        area.left + (area.right - area.left - size.cx) / 2,
        area.right - size.cx - padding,
    ];
    let y = [
        area.top + padding,
        area.top + (area.bottom - area.top - size.cy) / 2,
        area.bottom - size.cy - padding,
    ];
    POINT {
        x: x[position as usize % 3],
        y: y[position as usize / 3],
    }
}

#[allow(unsafe_code)]
unsafe extern "system" fn procedure(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match message {
        WM_NCHITTEST => return HTTRANSPARENT as LRESULT,
        WM_TIMER if wparam == HIDE_TIMER => {
            unsafe {
                KillTimer(window, HIDE_TIMER);
                ShowWindow(window, SW_HIDE);
            }
            return 0;
        }
        _ => {}
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
