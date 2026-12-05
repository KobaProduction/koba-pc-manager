use std::{
    mem::size_of,
    num::NonZeroIsize,
    ptr,
    time::{Duration, Instant},
};

use eframe::egui::{self, Ui, ViewportCommand};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::{
        Dwm::{DWMWA_CLOAK, DwmSetWindowAttribute},
        Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    },
    UI::{
        HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{
            GetWindowRect, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT, HTTOP,
            HTTOPLEFT, HTTOPRIGHT, IsZoomed, SM_CXPADDEDBORDER, SM_CXSIZEFRAME, SM_CYSIZEFRAME,
            SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos, WM_DPICHANGED, WM_NCDESTROY, WM_NCHITTEST,
        },
    },
};

use crate::presentation::Locale;

pub(crate) fn handle(window: &impl HasWindowHandle) -> Option<NonZeroIsize> {
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(window) => Some(window.hwnd),
        _ => None,
    }
}

#[allow(unsafe_code)]
pub(crate) fn cloak(window: NonZeroIsize, hidden: bool) -> bool {
    let value = i32::from(hidden);
    // DWM expects a Win32 BOOL. The handle belongs to the calling viewport.
    unsafe {
        DwmSetWindowAttribute(
            window.get() as HWND,
            DWMWA_CLOAK as u32,
            ptr::from_ref(&value).cast(),
            size_of::<i32>() as u32,
        ) >= 0
    }
}

#[allow(unsafe_code)]
fn fit_to_monitor(window: HWND, only_if_oversized: bool) {
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mut current = RECT::default();
    // Both rectangles are expressed in the viewport's physical desktop coordinates.
    unsafe {
        if IsZoomed(window) != 0 {
            return;
        }
        let screen = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        if screen.is_null()
            || GetMonitorInfoW(screen, &mut monitor) == 0
            || GetWindowRect(window, &mut current) == 0
        {
            return;
        }
        let work = monitor.rcWork;
        let current_width = current.right - current.left;
        let current_height = current.bottom - current.top;
        let width = current_width.min(work.right - work.left);
        let height = current_height.min(work.bottom - work.top);
        if only_if_oversized && (width, height) == (current_width, current_height) {
            return;
        }
        let left = current.left.clamp(work.left, work.right - width);
        let top = current.top.clamp(work.top, work.bottom - height);
        if (left, top, width, height) == (current.left, current.top, current_width, current_height)
        {
            return;
        }
        SetWindowPos(
            window,
            ptr::null_mut(),
            left,
            top,
            width,
            height,
            SWP_NOACTIVATE | SWP_NOZORDER,
        );
    }
}

pub(crate) struct Reveal {
    window: NonZeroIsize,
    rendered: Option<(u64, egui::Theme)>,
    appearance_deadline: Instant,
}

impl Reveal {
    pub(crate) fn prepare(window: &impl HasWindowHandle) -> Option<Self> {
        let window = handle(window)?;
        attach_resize_border(window);
        fit_to_monitor(window.get() as HWND, false);
        cloak(window, true).then_some(Self {
            window,
            rendered: None,
            appearance_deadline: Instant::now() + Duration::from_millis(150),
        })
    }

    /// Glow presents the frame after `App::ui` returns. Uncloak on the following repaint.
    pub(crate) fn after_ui(&mut self, context: &egui::Context, appearance_ready: bool) -> bool {
        let remaining = self
            .appearance_deadline
            .saturating_duration_since(Instant::now());
        if !appearance_ready && !remaining.is_zero() {
            context.request_repaint_after(remaining);
            return false;
        }
        let frame = context.cumulative_frame_nr();
        let theme = context.theme();
        if self
            .rendered
            .is_some_and(|(painted, painted_theme)| frame > painted && theme == painted_theme)
        {
            cloak(self.window, false);
            return true;
        }
        self.rendered = Some((frame, theme));
        context.request_repaint();
        false
    }
}

#[allow(unsafe_code)]
fn attach_resize_border(window: NonZeroIsize) {
    // The creation callback and the subclass both run on the native window's thread.
    unsafe { SetWindowSubclass(window.get() as HWND, Some(border_hit_test), 1, 0) };
}

#[allow(unsafe_code)]
unsafe extern "system" fn border_hit_test(
    window: HWND,
    message: u32,
    key: WPARAM,
    point: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    match message {
        WM_NCHITTEST => {
            let x = point as i16 as i32;
            let y = (point >> 16) as i16 as i32;
            if let Some(edge) = window_edge(window, x, y) {
                return edge as LRESULT;
            }
        }
        WM_NCDESTROY => {
            unsafe { RemoveWindowSubclass(window, Some(border_hit_test), id) };
        }
        WM_DPICHANGED => {
            // Winit preserves the previous logical size. Constrain its result only when the
            // new physical extent exceeds the target screen's available work area.
            let result = unsafe { DefSubclassProc(window, message, key, point) };
            fit_to_monitor(window, true);
            return result;
        }
        _ => {}
    }
    unsafe { DefSubclassProc(window, message, key, point) }
}

#[allow(unsafe_code)]
fn window_edge(window: HWND, x: i32, y: i32) -> Option<u32> {
    let mut bounds = RECT::default();
    // The hit-test coordinates come from the same DPI-aware Win32 desktop as the window rect.
    let (width, height) = unsafe {
        if IsZoomed(window) != 0 || GetWindowRect(window, &mut bounds) == 0 {
            return None;
        }
        let dpi = GetDpiForWindow(window).max(96);
        let padding = GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi);
        (
            GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + padding,
            GetSystemMetricsForDpi(SM_CYSIZEFRAME, dpi) + padding,
        )
    };
    if !(bounds.left..bounds.right).contains(&x) || !(bounds.top..bounds.bottom).contains(&y) {
        return None;
    }
    let column = i32::from(x >= bounds.right - width) - i32::from(x < bounds.left + width);
    let row = i32::from(y >= bounds.bottom - height) - i32::from(y < bounds.top + height);
    match (column, row) {
        (-1, -1) => Some(HTTOPLEFT),
        (0, -1) => Some(HTTOP),
        (1, -1) => Some(HTTOPRIGHT),
        (-1, 0) => Some(HTLEFT),
        (1, 0) => Some(HTRIGHT),
        (-1, 1) => Some(HTBOTTOMLEFT),
        (0, 1) => Some(HTBOTTOM),
        (1, 1) => Some(HTBOTTOMRIGHT),
        _ => None,
    }
}

pub(crate) fn caption(ui: &mut Ui, locale: Locale, navigation: impl FnOnce(&mut Ui)) {
    let style = egui::Frame::new()
        .fill(ui.visuals().panel_fill)
        .inner_margin(egui::Margin {
            left: 16,
            right: 4,
            top: 3,
            bottom: 3,
        });
    egui::Panel::top("window-caption")
        .frame(style)
        .show(ui, |ui| {
            let maximized = ui.input(|input| input.viewport().maximized == Some(true));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let spacing = ui.spacing_mut();
                spacing.item_spacing.x = 2.0;
                if caption_button(ui, CaptionButton::Close, locale.text("Close", "Закрыть"))
                {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Close);
                }
                let (button, label) = if maximized {
                    (
                        CaptionButton::Restore,
                        locale.text("Restore", "Восстановить"),
                    )
                } else {
                    (
                        CaptionButton::Maximize,
                        locale.text("Maximize", "Развернуть"),
                    )
                };
                if caption_button(ui, button, label) {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                }
                if caption_button(
                    ui,
                    CaptionButton::Minimize,
                    locale.text("Minimize", "Свернуть"),
                ) {
                    ui.ctx().send_viewport_cmd(ViewportCommand::Minimized(true));
                }
                navigation(ui);
                let (rect, drag) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), 32.0),
                    egui::Sense::click_and_drag(),
                );
                ui.painter().text(
                    rect.left_center(),
                    egui::Align2::LEFT_CENTER,
                    "Koba PC Manager",
                    egui::FontId::proportional(14.0),
                    ui.visuals().strong_text_color(),
                );
                if drag.double_clicked() {
                    ui.ctx()
                        .send_viewport_cmd(ViewportCommand::Maximized(!maximized));
                } else if drag.drag_started() {
                    ui.ctx().send_viewport_cmd(ViewportCommand::StartDrag);
                }
            });
        });
}

#[derive(Clone, Copy)]
enum CaptionButton {
    Minimize,
    Maximize,
    Restore,
    Close,
}

fn caption_button(ui: &mut Ui, symbol: CaptionButton, label: &str) -> bool {
    let response = ui.add_sized(
        [38.0, 30.0],
        egui::Button::new("").frame_when_inactive(false),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), label));
    let color = ui.style().interact(&response).fg_stroke.color;
    let stroke = egui::Stroke::new(1.15, color);
    let center = response.rect.center();
    let painter = ui.painter();
    let rect = egui::Rect::from_center_size(center, egui::vec2(9.0, 9.0));
    match symbol {
        CaptionButton::Minimize => {
            painter.hline(rect.x_range(), center.y + 3.0, stroke);
        }
        CaptionButton::Maximize => {
            painter.rect_stroke(rect, 0, stroke, egui::StrokeKind::Inside);
        }
        CaptionButton::Restore => {
            let front = rect.translate(egui::vec2(-1.5, 1.5));
            let back = rect.translate(egui::vec2(1.5, -1.5));
            painter.rect_stroke(front, 0, stroke, egui::StrokeKind::Inside);
            painter.line_segment([back.left_top(), back.right_top()], stroke);
            painter.line_segment([back.right_top(), back.right_bottom()], stroke);
        }
        CaptionButton::Close => {
            painter.line_segment([rect.left_top(), rect.right_bottom()], stroke);
            painter.line_segment([rect.right_top(), rect.left_bottom()], stroke);
        }
    }
    response.on_hover_text(label).clicked()
}
