use std::{
    io,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

use eframe::egui::{Context, ViewportCommand};
use koba_local_ipc::{
    activation::{Target, claim},
    installed::InstalledRuntime,
};
use tokio::sync::oneshot;

#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetWindowThreadProcessId, IsIconic, SW_RESTORE, ShowWindowAsync},
};

pub struct Instance {
    state: Arc<Mutex<State>>,
    _stop: oneshot::Sender<()>,
}

struct State {
    requested: Option<Target>,
    context: Option<Context>,
    #[cfg(windows)]
    window: Option<std::num::NonZeroIsize>,
}

impl State {
    fn activate(&mut self, target: Target) {
        if target != Target::Current || self.requested.is_none() {
            self.requested = Some(target);
        }
        #[cfg(windows)]
        if let Some(window) = self.window {
            restore(window.get() as HWND);
        }
        if let Some(context) = &self.context {
            context.request_repaint();
        }
    }
}

impl Instance {
    pub fn start(runtime: &InstalledRuntime, requested: Target) -> io::Result<Option<Self>> {
        let state = Arc::new(Mutex::new(State {
            requested: Some(requested),
            context: None,
            #[cfg(windows)]
            window: None,
        }));
        let server_state = state.clone();
        let endpoint = runtime.session_endpoint.clone();
        let identity = runtime.identity.clone();
        let (ready, result) = mpsc::sync_channel(1);
        let (stop, closed) = oneshot::channel();
        thread::Builder::new()
            .name("koba-manager-activation".into())
            .spawn(move || {
                let runtime = match tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                {
                    Ok(runtime) => runtime,
                    Err(error) => {
                        let _ = ready.send(Err(error));
                        return;
                    }
                };
                runtime.block_on(async move {
                    let host = match claim(&endpoint, identity, requested).await {
                        Ok(Some(host)) => host,
                        reply => {
                            let _ = ready.send(reply.map(|_| false));
                            return;
                        }
                    };
                    if ready.send(Ok(true)).is_err() {
                        return;
                    }
                    tokio::select! {
                        result = host.run(move |target| {
                            if let Ok(mut state) = server_state.lock() {
                                state.activate(target);
                            }
                        }) => {
                            if let Err(error) = result { eprintln!("Manager activation: {error}"); }
                        }
                        _ = closed => {},
                    }
                });
            })?;
        let owned = result
            .recv_timeout(Duration::from_secs(8))
            .map_err(io::Error::other)??;
        Ok(owned.then_some(Self { state, _stop: stop }))
    }

    pub fn next(&self, context: &Context, frame: &eframe::Frame) -> Option<Target> {
        let mut state = self.state.lock().ok()?;
        if state.context.is_none() {
            state.context = Some(context.clone());
        }
        #[cfg(windows)]
        if let Ok(handle) = frame.window_handle()
            && let RawWindowHandle::Win32(handle) = handle.as_raw()
        {
            state.window = Some(handle.hwnd);
        }
        #[cfg(not(windows))]
        let _ = frame;
        let target = state.requested.take()?;
        #[cfg(not(windows))]
        context.send_viewport_cmd(ViewportCommand::Minimized(false));
        context.send_viewport_cmd(ViewportCommand::Focus);
        Some(target)
    }
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn restore(window: HWND) {
    let mut process = 0;
    // A minimized window may stop rendering. Post restore to its owner thread directly.
    unsafe {
        if GetWindowThreadProcessId(window, &mut process) != 0
            && process == std::process::id()
            && IsIconic(window) != 0
        {
            ShowWindowAsync(window, SW_RESTORE);
        }
    }
}
