mod discovery;
pub mod host;
mod io;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use crate::tag_memory::TagMemory;
use koba_domain::nfc::{Snapshot, Status, WriteRequest};
use tokio::sync::mpsc;

use self::io::{Device, StopEvent};

const EVENT_MODE: u16 = 0x10a8;

pub struct Tag {
    link: Option<Arc<Link>>,
    watcher: Option<Watcher>,
    invalidate: mpsc::Sender<()>,
}

impl Tag {
    pub fn new(invalidate: mpsc::Sender<()>) -> Self {
        Self {
            link: None,
            watcher: None,
            invalidate,
        }
    }

    pub fn read(&mut self) -> Snapshot {
        match self.observe() {
            Ok(snapshot) => snapshot,
            Err(Status::Absent) => Snapshot {
                status: Status::Absent,
                ..Default::default()
            },
            Err(status) => {
                if status == Status::Unavailable {
                    self.watcher.take();
                    self.link.take();
                }
                Snapshot {
                    status,
                    present: true,
                    name: "NXP NTAG5".into(),
                    ..Default::default()
                }
            }
        }
    }

    pub fn write(&mut self, request: &WriteRequest) -> (Status, Snapshot) {
        let current = self.read();
        if let Err(status) = request.validate(&current) {
            return (status, current);
        }
        let Some(link) = self.link.as_ref() else {
            return (Status::Unavailable, current);
        };
        let result = link.write_message(request);
        let observed = self.read();
        match result {
            Ok(()) if observed.status == Status::Ready && observed.content == request.content => {
                (Status::Ready, observed)
            }
            Ok(()) | Err(Status::UnknownOutcome) => (
                Status::UnknownOutcome,
                Snapshot {
                    status: Status::UnknownOutcome,
                    writable: false,
                    ..observed
                },
            ),
            Err(status) => (status, observed),
        }
    }

    fn observe(&mut self) -> Result<Snapshot, Status> {
        if self.link.is_none() {
            if !discovery::present()? {
                return Err(Status::Absent);
            }
            discovery::qualify_driver()?;
            let link = Arc::new(Link {
                device: Device::open()?,
                ordinary_io: Mutex::new(()),
                events_active: AtomicBool::new(false),
            });
            self.watcher = Watcher::start(link.clone(), self.invalidate.clone()).ok();
            self.link = Some(link);
        }
        self.link.as_ref().ok_or(Status::Unavailable)?.snapshot()
    }
}

struct Link {
    device: Device,
    ordinary_io: Mutex<()>,
    events_active: AtomicBool,
}

impl Link {
    fn set_event_mode(&self, mode: u8) -> Result<(), Status> {
        let address = EVENT_MODE.to_be_bytes();
        self.write_bytes(&[address[0], address[1], 0, 0x0f, mode])?;
        if self.register(EVENT_MODE)? & 0x0f != mode {
            return Err(Status::UnknownOutcome);
        }
        Ok(())
    }
}

impl TagMemory for Link {
    fn native_events(&self) -> bool {
        self.events_active.load(Ordering::Acquire)
    }

    fn exchange(&self, input: &[u8], reply: &mut [u8]) -> Result<(), Status> {
        let _slot = self.ordinary_io.lock().map_err(|_| Status::Failed)?;
        self.device.exchange(input, reply)
    }

    fn write_bytes(&self, input: &[u8]) -> Result<(), Status> {
        let _slot = self.ordinary_io.lock().map_err(|_| Status::Failed)?;
        self.device.write(input)
    }
}

struct Watcher {
    stop: Arc<StopEvent>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Watcher {
    fn start(link: Arc<Link>, invalidate: mpsc::Sender<()>) -> Result<Self, Status> {
        let stop = Arc::new(StopEvent::new()?);
        let signal = stop.clone();
        let thread = thread::Builder::new()
            .name("koba-nfc-events".into())
            .spawn(move || {
                let Ok(original) = link.register(EVENT_MODE) else {
                    return;
                };
                if !signal.signalled() && link.set_event_mode(1).is_ok() {
                    link.events_active.store(true, Ordering::Release);
                    let _ = invalidate.try_send(());
                    while !signal.signalled() && link.device.wait_interrupt(&signal).is_ok() {
                        let _ = invalidate.try_send(());
                    }
                }
                link.events_active.store(false, Ordering::Release);
                if link
                    .register(EVENT_MODE)
                    .is_ok_and(|value| value & 0x0f == 1)
                {
                    let _ = link.set_event_mode(original & 0x0f);
                }
                let _ = invalidate.try_send(());
            })
            .map_err(|_| Status::Failed)?;
        Ok(Self {
            stop,
            thread: Some(thread),
        })
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        // The event thread keeps the link alive while it drains and restores the volatile mode.
        self.stop.signal();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
