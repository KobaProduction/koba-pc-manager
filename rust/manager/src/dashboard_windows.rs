use std::{
    io::{self, BufRead},
    mem::size_of,
    num::NonZeroIsize,
    ptr,
    sync::mpsc,
};

use eframe::egui::{Context, ViewportCommand};
use raw_window_handle::HasWindowHandle;
use windows_sys::Win32::{
    Foundation::{HWND, POINT, RECT},
    Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
    },
    UI::{
        HiDpi::GetDpiForWindow,
        WindowsAndMessaging::{
            GetCursorPos, GetForegroundWindow, GetWindowRect, SW_HIDE, SW_SHOWNOACTIVATE,
            SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, ShowWindow,
        },
    },
};

use crate::window_windows::{cloak, handle};

pub(crate) struct Popup {
    window: NonZeroIsize,
    commands: mpsc::Receiver<Intent>,
    phase: Phase,
    anchor: Option<[i32; 4]>,
    painted: Option<u64>,
    has_frame: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Preparing,
    Hidden,
    Presenting,
    Visible,
}

enum Intent {
    Toggle([i32; 4]),
    Show([i32; 4]),
    Hide,
}

impl Intent {
    fn parse(line: &str) -> Option<Self> {
        let line = line.strip_suffix('\n')?;
        let mut words = line.split_ascii_whitespace();
        let verb = words.next()?;
        if verb == "hide" {
            return words.next().is_none().then_some(Self::Hide);
        }
        let mut anchor = [0; 4];
        for coordinate in &mut anchor {
            *coordinate = words.next()?.parse().ok()?;
        }
        if words.next().is_some() {
            return None;
        }
        match verb {
            "toggle" => Some(Self::Toggle(anchor)),
            "show" => Some(Self::Show(anchor)),
            _ => None,
        }
    }
}

impl Popup {
    pub(crate) fn prepare(creation: &eframe::CreationContext<'_>) -> io::Result<Self> {
        let window =
            handle(creation).ok_or_else(|| io::Error::other("dashboard window unavailable"))?;
        let context = creation.egui_ctx.clone();
        let phase = if cloak(window, true) {
            context.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
            Phase::Preparing
        } else {
            Phase::Hidden
        };
        let (sender, commands) = mpsc::channel();
        std::thread::Builder::new()
            .name("koba-tray-popup-owner".into())
            .spawn(move || {
                let mut pipe = io::stdin().lock();
                let mut line = String::new();
                while pipe.read_line(&mut line).is_ok_and(|count| count != 0) {
                    if let Some(intent) = Intent::parse(&line) {
                        if sender.send(intent).is_err() {
                            return;
                        }
                        context.request_repaint();
                    }
                    line.clear();
                }
                drop(sender);
                context.request_repaint();
            })?;
        Ok(Self {
            window,
            commands,
            phase,
            anchor: None,
            painted: None,
            has_frame: false,
        })
    }

    pub(crate) fn update(&mut self, context: &Context, frame: &eframe::Frame) {
        loop {
            match self.commands.try_recv() {
                Ok(Intent::Hide) => self.hide(context),
                Ok(Intent::Toggle(_)) if self.is_open() => self.hide(context),
                Ok(Intent::Toggle(anchor) | Intent::Show(anchor)) => {
                    self.show(context, frame, anchor)
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    context.send_viewport_cmd(ViewportCommand::Close);
                    return;
                }
                Err(mpsc::TryRecvError::Empty) => break,
            }
        }
        if self
            .painted
            .is_some_and(|painted| context.cumulative_frame_nr() > painted)
        {
            self.has_frame = true;
            match self.phase {
                Phase::Preparing => self.phase = Phase::Hidden,
                Phase::Presenting => {
                    self.reveal(context);
                }
                _ => {}
            }
            self.painted = None;
        }
    }

    fn show(&mut self, context: &Context, frame: &eframe::Frame, anchor: [i32; 4]) {
        self.anchor = Some(anchor);
        let point = center(anchor);
        let moved_to_another_monitor = monitor_changed(self.window, point);
        let width = moved_to_another_monitor
            .then(|| (crate::dashboard::WIDTH * context.pixels_per_point()).round() as i32);
        place(frame, point, width, None);
        if self.phase == Phase::Visible {
            context.send_viewport_cmd(ViewportCommand::Focus);
            return;
        }
        if self.has_frame && self.phase == Phase::Hidden && !moved_to_another_monitor {
            self.reveal(context);
            return;
        }
        self.phase = Phase::Presenting;
        self.painted = None;
        context.send_viewport_cmd(ViewportCommand::Visible(true));
        context.send_viewport_cmd(ViewportCommand::RequestPaintWhileHidden);
    }

    pub(crate) fn hide(&mut self, context: &Context) {
        if self.phase == Phase::Preparing {
            return;
        }
        self.phase = Phase::Hidden;
        self.painted = None;
        if cloak(self.window, true) {
            yield_focus(self.window);
        } else {
            self.has_frame = false;
            context.send_viewport_cmd(ViewportCommand::Visible(false));
        }
    }

    fn reveal(&mut self, context: &Context) {
        self.phase = Phase::Visible;
        cloak(self.window, false);
        context.send_viewport_cmd(ViewportCommand::Focus);
    }

    pub(crate) fn is_open(&self) -> bool {
        matches!(self.phase, Phase::Presenting | Phase::Visible)
    }

    pub(crate) fn after_ui(&mut self, context: &Context, layout_stable: bool) {
        if matches!(self.phase, Phase::Preparing | Phase::Presenting)
            && self.painted.is_none()
            && layout_stable
            && viewport_at_native_scale(self.window, context)
        {
            self.painted = Some(context.cumulative_frame_nr());
            context.request_repaint();
        }
    }

    pub(crate) fn anchor(&self) -> Option<[i32; 2]> {
        self.anchor.map(center)
    }

    #[allow(unsafe_code)]
    pub(crate) fn pointer_on_icon(&self) -> bool {
        let Some([left, top, right, bottom]) = self.anchor else {
            return false;
        };
        let mut point = POINT::default();
        // A click on the icon is followed by the tray's own toggle event.
        (unsafe { GetCursorPos(&mut point) != 0 })
            && (left..right).contains(&point.x)
            && (top..bottom).contains(&point.y)
    }
}

#[allow(unsafe_code)]
fn viewport_at_native_scale(window: NonZeroIsize, context: &Context) -> bool {
    // Wait for winit's scale event before publishing a frame rendered for a different monitor.
    let dpi = unsafe { GetDpiForWindow(window.get() as HWND) };
    dpi == 0
        || context
            .native_pixels_per_point()
            .is_some_and(|scale| (scale * 96.0).round() as u32 == dpi)
}

#[allow(unsafe_code)]
fn monitor_changed(window: NonZeroIsize, [x, y]: [i32; 2]) -> bool {
    // Both APIs use physical desktop coordinates, including negative monitor origins.
    unsafe {
        MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST)
            != MonitorFromWindow(window.get() as HWND, MONITOR_DEFAULTTONEAREST)
    }
}

#[allow(unsafe_code)]
fn yield_focus(window: NonZeroIsize) {
    let window = window.get() as HWND;
    // Keep an already-painted DWM surface warm. A focused popup must first give the focus back.
    unsafe {
        if GetForegroundWindow() == window {
            ShowWindow(window, SW_HIDE);
            ShowWindow(window, SW_SHOWNOACTIVATE);
        }
    }
}

fn center([left, top, right, bottom]: [i32; 4]) -> [i32; 2] {
    [left.midpoint(right), top.midpoint(bottom)]
}

#[allow(unsafe_code)]
pub fn place(
    window: &impl HasWindowHandle,
    [x, y]: [i32; 2],
    width: Option<i32>,
    height: Option<i32>,
) {
    let Some(window) = handle(window) else {
        return;
    };
    let hwnd = window.get() as HWND;
    let anchor = POINT { x, y };
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut view = RECT::default();
    // Work area, anchor and window rectangle all use virtual-desktop screen coordinates.
    unsafe {
        let screen = MonitorFromPoint(anchor, MONITOR_DEFAULTTONEAREST);
        if screen.is_null()
            || GetMonitorInfoW(screen, &mut monitor) == 0
            || GetWindowRect(hwnd, &mut view) == 0
        {
            return;
        }
        let current = view;
        if let Some(width) = width {
            view.right = view.left + width;
        }
        if let Some(height) = height {
            view.bottom = view.top + height;
        }
        let (x, y, width, height) = rectangle(anchor, monitor.rcWork, view);
        if (x, y, x + width, y + height)
            == (current.left, current.top, current.right, current.bottom)
        {
            return;
        }
        SetWindowPos(
            hwnd,
            ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
}

fn rectangle(anchor: POINT, work: RECT, view: RECT) -> (i32, i32, i32, i32) {
    let width = (view.right - view.left).min(work.right - work.left);
    let height = (view.bottom - view.top).min(work.bottom - work.top);
    let middle_y = work.top + (work.bottom - work.top) / 2;
    let top = if anchor.y >= middle_y {
        anchor.y - height - 12
    } else {
        anchor.y + 12
    };
    let x = (anchor.x - width / 2).clamp(work.left, work.right - width);
    let y = top.clamp(work.top, work.bottom - height);
    (x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popup_uses_the_work_area_of_a_monitor_left_of_the_primary() {
        let area = RECT {
            left: -1366,
            top: -40,
            right: 0,
            bottom: 688,
        };
        let view = RECT {
            left: 0,
            top: 0,
            right: 400,
            bottom: 300,
        };
        assert_eq!(
            rectangle(POINT { x: -5, y: 722 }, area, view),
            (-400, 388, 400, 300)
        );
        assert_eq!(
            rectangle(POINT { x: -1360, y: -38 }, area, view),
            (-1366, -26, 400, 300)
        );
    }
}
