use std::{
    io,
    path::PathBuf,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};

use eframe::egui;

use crate::presentation::Manager;

pub struct Capture {
    output: Option<(PathBuf, Sender<io::Result<()>>)>,
    deadline: Instant,
}

impl Capture {
    pub fn new(path: PathBuf, result: Sender<io::Result<()>>) -> Self {
        Self {
            output: Some((path, result)),
            deadline: Instant::now() + Duration::from_secs(8),
        }
    }

    pub fn frame(&mut self, context: &egui::Context, ready: bool) {
        let now = Instant::now();
        if now >= self.deadline {
            context.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }
        context.request_repaint_after(self.deadline - now);
        if ready && let Some((path, report)) = self.output.take() {
            let closing_context = context.clone();
            context.request_screenshot(move |pixels| {
                let result = image::save_buffer_with_format(
                    &path,
                    pixels.as_raw(),
                    pixels.width() as u32,
                    pixels.height() as u32,
                    image::ColorType::Rgba8,
                    image::ImageFormat::Png,
                )
                .map_err(io::Error::other);
                let _ = report.send(result);
                closing_context.send_viewport_cmd(egui::ViewportCommand::Close);
            });
        }
    }
}

pub struct CaptureApp {
    manager: Manager,
    capture: Capture,
    ready_last_frame: bool,
}

impl CaptureApp {
    pub fn new(manager: Manager, capture: Capture) -> Self {
        Self {
            manager,
            capture,
            ready_last_frame: false,
        }
    }
}

impl eframe::App for CaptureApp {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.manager.ui(ui, frame);
        let ready = self.manager.ready();
        if ready && !self.ready_last_frame {
            ui.request_repaint();
        }
        self.capture.frame(ui.ctx(), ready && self.ready_last_frame);
        self.ready_last_frame = ready;
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        self.manager.clear_color(visuals)
    }
}
