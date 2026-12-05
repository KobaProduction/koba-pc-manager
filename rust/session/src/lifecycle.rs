use std::{
    io, ptr,
    sync::{Arc, Condvar, Mutex, mpsc},
    thread,
    time::Duration,
};

use koba_domain::shortcuts::{Chord, exact_chord};
use tokio::sync::{mpsc as async_channel, watch};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId},
    UI::{
        Input::KeyboardAndMouse::{
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey,
        },
        WindowsAndMessaging::{
            CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
            GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, MSG, PostQuitMessage,
            PostThreadMessageW, RegisterClassW, SetWindowLongPtrW, TranslateMessage, WM_CLOSE,
            WM_DESTROY, WM_DISPLAYCHANGE, WM_ENDSESSION, WM_HOTKEY, WM_NCCREATE,
            WM_QUERYENDSESSION, WM_QUIT, WNDCLASSW, WS_OVERLAPPEDWINDOW,
        },
    },
};

type Flush = Arc<(Mutex<bool>, Condvar)>;
type MicrophoneKey = (Chord, async_channel::Sender<()>);
const MICROPHONE_KEY: i32 = 0x5242;

pub struct Host {
    thread: u32,
    flush: Flush,
    shutting_down: watch::Receiver<bool>,
}

impl Host {
    pub fn start(
        invalidate: Option<async_channel::Sender<()>>,
        microphone: Option<MicrophoneKey>,
    ) -> io::Result<Self> {
        let flush = Arc::new((Mutex::new(false), Condvar::new()));
        let (stop, shutting_down) = watch::channel(false);
        let signals = Signals {
            flush: flush.clone(),
            stop,
            invalidate,
            microphone,
        };
        let (ready, result) = mpsc::sync_channel(0);
        thread::Builder::new()
            .name("koba-session-windows-events".into())
            .spawn(move || {
                run(signals, ready);
            })?;
        let thread = result
            .recv_timeout(Duration::from_secs(3))
            .map_err(io::Error::other)??;
        Ok(Self {
            thread,
            flush,
            shutting_down,
        })
    }

    pub async fn shutdown(&mut self) -> io::Result<()> {
        self.shutting_down
            .wait_for(|requested| *requested)
            .await
            .map_err(io::Error::other)?;
        Ok(())
    }
}

impl Drop for Host {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let (completed, wake) = &*self.flush;
        if let Ok(mut completed) = completed.lock() {
            *completed = true;
            wake.notify_all();
        }
        // The thread ID comes from the owned hidden window's message loop.
        unsafe { PostThreadMessageW(self.thread, WM_QUIT, 0, 0) };
    }
}

struct Signals {
    flush: Flush,
    stop: watch::Sender<bool>,
    invalidate: Option<async_channel::Sender<()>>,
    microphone: Option<MicrophoneKey>,
}

#[allow(unsafe_code)]
fn run(signals: Signals, ready: mpsc::SyncSender<io::Result<u32>>) {
    let window = match window(&signals) {
        Ok(window) => window,
        Err(error) => {
            let _ = ready.send(Err(error));
            return;
        }
    };
    let registered = signals
        .microphone
        .as_ref()
        .is_some_and(|(chord, _)| register(window, *chord));
    if ready.send(Ok(unsafe { GetCurrentThreadId() })).is_ok() {
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, ptr::null_mut(), 0, 0) } > 0 {
            unsafe {
                TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
    unsafe {
        if registered {
            UnregisterHotKey(window, MICROPHONE_KEY);
        }
        DestroyWindow(window);
    }
}

#[allow(unsafe_code)]
fn register(window: HWND, chord: Chord) -> bool {
    let mut modifiers = MOD_NOREPEAT;
    for (enabled, value) in [
        (chord.control, MOD_CONTROL),
        (chord.alt, MOD_ALT),
        (chord.shift, MOD_SHIFT),
    ] {
        if enabled {
            modifiers |= value;
        }
    }
    let Some(key) = chord.letter else {
        return false;
    };
    // The hotkey belongs to the resident window and cannot be triggered with extra held keys.
    unsafe { RegisterHotKey(window, MICROPHONE_KEY, modifiers, u32::from(key)) != 0 }
}

#[allow(unsafe_code)]
fn window(signals: &Signals) -> io::Result<HWND> {
    let class: Vec<_> = "KobaPcManagerResidentSession"
        .encode_utf16()
        .chain([0])
        .collect();
    // The Rust receiver and the stack data outlive this top-level hidden window.
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let registration = WNDCLASSW {
            hInstance: module,
            lpfnWndProc: Some(procedure),
            lpszClassName: class.as_ptr(),
            ..Default::default()
        };
        if RegisterClassW(&registration) == 0 {
            return Err(io::Error::last_os_error());
        }
        let window = CreateWindowExW(
            0,
            class.as_ptr(),
            class.as_ptr(),
            WS_OVERLAPPEDWINDOW,
            0,
            0,
            0,
            0,
            ptr::null_mut(),
            ptr::null_mut(),
            module,
            ptr::from_ref(signals).cast(),
        );
        if window.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(window)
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
        let creation = unsafe { &*(lparam as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, creation.lpCreateParams as isize) };
    }
    if message == WM_QUERYENDSESSION {
        return 1;
    }
    if message == WM_DESTROY {
        unsafe { PostQuitMessage(0) };
        return 0;
    }
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const Signals;
    if let Some(state) = unsafe { state.as_ref() } {
        if message == WM_CLOSE || (message == WM_ENDSESSION && wparam != 0) {
            state.stop.send_replace(true);
            let (completed, wake) = &*state.flush;
            if let Ok(completed) = completed.lock() {
                let _ = wake
                    .wait_timeout_while(completed, Duration::from_secs(4), |completed| !*completed);
            }
            return 0;
        }
        if message == WM_DISPLAYCHANGE
            && let Some(invalidate) = &state.invalidate
        {
            let _ = invalidate.try_send(());
        }
        if message == WM_HOTKEY
            && wparam == MICROPHONE_KEY as usize
            && let Some((chord, events)) = &state.microphone
            && exact_chord(*chord, crate::vendor_input::capture(), true)
        {
            let _ = events.try_send(());
            return 0;
        }
    }
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}
