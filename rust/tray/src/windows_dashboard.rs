use std::{
    io::{self, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
        mpsc,
    },
    thread,
};

use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::windows::NO_CONSOLE;

#[derive(Clone, Copy, Debug)]
pub enum Intent {
    Toggle([i32; 4]),
    Show([i32; 4]),
    Hide,
}

pub struct Host {
    commands: mpsc::SyncSender<Intent>,
    pid: Arc<AtomicU32>,
}

impl Host {
    pub fn start(manager: PathBuf) -> io::Result<Self> {
        let (commands, requests) = mpsc::sync_channel(16);
        let pid = Arc::new(AtomicU32::new(0));
        let observed = pid.clone();
        thread::Builder::new()
            .name("koba-tray-dashboard".into())
            .spawn(move || {
                let mut child = spawn(&manager, &observed).ok();
                while let Ok(intent) = requests.recv() {
                    if let Err(error) = deliver(&manager, &observed, &mut child, intent) {
                        eprintln!("Koba tray dashboard: {error}");
                    }
                }
                if let Some(mut process) = child {
                    // EOF makes the popup exit even if its native window is hidden.
                    process.stdin.take();
                    let _ = process.wait();
                }
            })?;
        Ok(Self { commands, pid })
    }

    pub fn request(&self, intent: Intent) {
        if !matches!(intent, Intent::Hide) {
            grant_foreground(self.pid());
        }
        if let Err(error) = self.commands.try_send(intent) {
            eprintln!("Koba tray dashboard: {error}");
        }
    }

    pub fn pid(&self) -> u32 {
        self.pid.load(Ordering::Acquire)
    }
}

fn spawn(manager: &Path, pid: &AtomicU32) -> io::Result<Child> {
    let child = Command::new(manager)
        .arg("--tray-dashboard")
        .stdin(Stdio::piped())
        .creation_flags(NO_CONSOLE)
        .spawn();
    pid.store(child.as_ref().map_or(0, Child::id), Ordering::Release);
    child
}

fn deliver(
    manager: &Path,
    pid: &AtomicU32,
    child: &mut Option<Child>,
    intent: Intent,
) -> io::Result<()> {
    let hide = matches!(intent, Intent::Hide);
    for attempt in 0..2 {
        if child
            .as_mut()
            .is_some_and(|process| !matches!(process.try_wait(), Ok(None)))
        {
            retire(child, pid);
        }
        if child.is_none() {
            if hide {
                return Ok(());
            }
            *child = Some(spawn(manager, pid)?);
            grant_foreground(pid.load(Ordering::Acquire));
        }
        let body = intent.body();
        let Some(pipe) = child.as_mut().and_then(|process| process.stdin.as_mut()) else {
            retire(child, pid);
            continue;
        };
        if let Err(error) = pipe.write_all(body.as_bytes()) {
            retire(child, pid);
            if attempt == 0 && !hide {
                continue;
            }
            return Err(error);
        }
        // Once the delimiter has been attempted, this click may have reached the popup.
        let result = pipe.write_all(b"\n");
        if result.is_err() {
            retire(child, pid);
        }
        return result;
    }
    Err(io::Error::other("the dashboard input pipe is unavailable"))
}

fn retire(child: &mut Option<Child>, pid: &AtomicU32) {
    if let Some(mut process) = child.take() {
        let _ = process.kill();
        let _ = process.wait();
        pid.store(0, Ordering::Release);
    }
}

impl Intent {
    fn body(self) -> String {
        let (verb, [left, top, right, bottom]) = match self {
            Self::Toggle(bounds) => ("toggle", bounds),
            Self::Show(bounds) => ("show", bounds),
            Self::Hide => return "hide".into(),
        };
        format!("{verb} {left} {top} {right} {bottom}")
    }
}

#[allow(unsafe_code)]
fn grant_foreground(pid: u32) {
    if pid != 0 {
        // The Explorer callback can transfer its foreground grant to the popup process.
        unsafe { AllowSetForegroundWindow(pid) };
    }
}
