#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub use windows::{Observer, control};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub playback: Option<&'static str>,
    pub play: bool,
    pub pause: bool,
    pub next: bool,
    pub previous: bool,
}
