#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(any(windows, target_os = "linux"))]
mod activation;
mod capture;
mod controls;
#[cfg(any(windows, target_os = "linux"))]
mod dashboard;
#[cfg(any(windows, target_os = "linux"))]
mod dashboard_indicators;
#[cfg(windows)]
mod dashboard_windows;
mod device_page;
mod icons;
mod integrations;
mod nfc;
mod presentation;
mod presets;
#[cfg(any(windows, target_os = "linux"))]
mod update;
#[cfg(windows)]
mod window_windows;

use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use eframe::egui;
use koba_domain::RefreshResult;
use koba_local_ipc::{RefreshState, Session, ViewState, preferences::PreferenceChannel};
use presentation::{Manager, Page, PreviewDialog};

const MANAGER_SIZE: [f32; 2] = [900.0, 620.0];
const MANAGER_MIN_SIZE: [f32; 2] = [440.0, 320.0];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => launch_installed(InstalledPage::Current)?,
        [mode] if mode == "--overview" => launch_installed(InstalledPage::Overview)?,
        [mode] if mode == "--updates" => launch_installed(InstalledPage::Updates)?,
        #[cfg(any(windows, target_os = "linux"))]
        [mode] if mode == "--background-update" => update::background_notice()?,
        #[cfg(windows)]
        [mode] if mode == "--tray-dashboard" => launch_tray_dashboard()?,
        [mode] if mode == "--dashboard" => launch_dashboard(None)?,
        #[cfg(windows)]
        [mode, x, y] if mode == "--dashboard" => launch_dashboard(Some([x.parse()?, y.parse()?]))?,
        [help] if help == "--help" => println!("{USAGE}"),
        [mode, endpoint, identity] if mode == "--probe-preferences" => {
            let channel =
                PreferenceChannel::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            probe_preferences(&channel)?;
        }
        [mode, endpoint, identity] => {
            let session = Session::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            match mode.as_str() {
                "--connect" => launch(Some(session), None, None)?,
                "--probe" | "--probe-refresh" => probe(&session, mode == "--probe-refresh")?,
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into()),
            }
        }
        [mode, endpoint, identity, preferences] if mode == "--connect" => {
            let session = Session::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            let channel =
                PreferenceChannel::new(preferences.clone(), session.expected_identity().clone())?;
            launch(Some(session), Some(channel), None)?;
        }
        [mode, endpoint, identity, output] if mode == "--capture" => {
            let session = Session::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            launch(Some(session), None, Some(PathBuf::from(output)))?;
        }
        [
            mode,
            endpoint,
            identity,
            preferences,
            output,
            width,
            height,
            page @ ..,
        ] if mode == "--capture-layout" => {
            let session = Session::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            let channel =
                PreferenceChannel::new(preferences.clone(), session.expected_identity().clone())?;
            let size = [
                f32::from(width.parse::<u16>()?).clamp(MANAGER_MIN_SIZE[0], 1800.0),
                f32::from(height.parse::<u16>()?).clamp(MANAGER_MIN_SIZE[1], 1200.0),
            ];
            let (page, preview) = capture_page(page)?;
            manager_window(Some(PathBuf::from(output)), size, move |context| {
                Manager::new(context, Some(session), Some(channel)).at_page(page, preview)
            })?;
        }
        #[cfg(any(windows, target_os = "linux"))]
        [
            mode,
            endpoint,
            identity,
            preferences,
            output,
            placement @ ..,
        ] if mode == "--capture-dashboard" => {
            let session = Session::from_legacy_build(endpoint.clone(), Path::new(identity))?;
            let channel =
                PreferenceChannel::new(preferences.clone(), session.expected_identity().clone())?;
            let anchor = match placement {
                [] => None,
                [x, y] if cfg!(windows) => Some([x.parse()?, y.parse()?]),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into()),
            };
            dashboard_window(session, channel, anchor, Some(PathBuf::from(output)), false)?;
        }
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE).into()),
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
fn launch_installed(page: InstalledPage) -> Result<(), Box<dyn std::error::Error>> {
    use koba_local_ipc::activation::Target;
    use koba_local_ipc::installed::InstalledRuntime;
    match InstalledRuntime::locate() {
        Ok(installed) => {
            let target = match page {
                InstalledPage::Current => Target::Current,
                InstalledPage::Overview => Target::Overview,
                InstalledPage::Updates => Target::Updates,
            };
            let Some(instance) = activation::Instance::start(&installed, target)? else {
                return Ok(());
            };
            #[cfg(target_os = "linux")]
            let _ = std::process::Command::new(installed.bin.join("start-session")).spawn();
            let session = installed.session()?;
            let preferences = installed.preferences()?;
            manager_window(None, MANAGER_SIZE, move |context| {
                let mut manager = Manager::new(context, Some(session), Some(preferences));
                manager.set_activation(instance);
                manager
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => launch(None, None, None),
        Err(error) => Err(error.into()),
    }
}

#[cfg(not(any(windows, target_os = "linux")))]
fn launch_installed(_: InstalledPage) -> Result<(), Box<dyn std::error::Error>> {
    launch(None, None, None)
}

enum InstalledPage {
    Current,
    Overview,
    Updates,
}

const USAGE: &str = "\
koba-manager --dashboard
koba-manager --connect <session> <build-identity.json> [preferences-endpoint]
koba-manager --probe | --probe-refresh <session> <build-identity.json>
koba-manager --probe-preferences <preferences-endpoint> <build-identity.json>
koba-manager --capture <session> <build-identity.json> <capture.png>
koba-manager --capture-layout <session> <build-identity.json> <preferences> <capture.png> <width> <height> [view]
koba-manager --capture-dashboard <session> <build-identity.json> <preferences> <capture.png> [<x> <y>]";

fn capture_page(view: &[String]) -> io::Result<(Page, Option<PreviewDialog>)> {
    use integrations::Preview;
    let name = match view {
        [] => "overview",
        [name] => name.as_str(),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
    };
    Ok(match name {
        "overview" => (Page::Overview, None),
        "device" => (Page::Device, None),
        "hotkeys" => (Page::Hotkeys, None),
        "home-assistant" => (Page::HomeAssistant, None),
        "mcp" => (Page::Mcp, None),
        "settings" => (Page::Settings, None),
        "about" => (Page::About, None),
        "license" => (Page::About, Some(PreviewDialog::License)),
        "reset-settings" => (Page::Settings, Some(PreviewDialog::ResetSettings)),
        "nfc-records" => (Page::Device, Some(PreviewDialog::NfcRecords)),
        "nfc-edit" => (Page::Device, Some(PreviewDialog::NfcEdit)),
        "presets" => (Page::Settings, Some(PreviewDialog::Presets)),
        "pairing" => (
            Page::HomeAssistant,
            Some(PreviewDialog::Integration(Preview::Pairing)),
        ),
        "ha-addresses" => (
            Page::HomeAssistant,
            Some(PreviewDialog::Integration(Preview::Addresses)),
        ),
        "mcp-addresses" => (
            Page::Mcp,
            Some(PreviewDialog::Integration(Preview::Addresses)),
        ),
        "mcp-permissions" => (
            Page::Mcp,
            Some(PreviewDialog::Integration(Preview::Permissions)),
        ),
        _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, USAGE)),
    })
}

fn launch(
    session: Option<Session>,
    preferences: Option<PreferenceChannel>,
    capture_path: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    manager_window(capture_path, MANAGER_SIZE, move |context| {
        Manager::new(context, session, preferences)
    })
}

fn manager_window(
    capture_path: Option<PathBuf>,
    size: [f32; 2],
    create: impl FnOnce(&egui::Context) -> Manager + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let config = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("production.koba.PCManager")
            .with_icon(app_icon()?)
            .with_decorations(!cfg!(windows))
            .with_active(capture_path.is_none())
            .with_inner_size(size)
            .with_min_inner_size(MANAGER_MIN_SIZE),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let (report, result) = std::sync::mpsc::channel();
    let capture = capture_path.map(|path| capture::Capture::new(path, report));
    let capturing = capture.is_some();
    eframe::run_native(
        "Koba PC Manager",
        config,
        Box::new(move |creation| {
            let manager = create(&creation.egui_ctx);
            #[cfg(windows)]
            let manager = {
                let mut manager = manager;
                manager.prepare_window(creation);
                manager
            };
            Ok(match capture {
                Some(capture) => {
                    Box::new(capture::CaptureApp::new(manager, capture)) as Box<dyn eframe::App>
                }
                None => Box::new(manager),
            })
        }),
    )?;
    if capturing {
        result.try_recv()??;
    }
    Ok(())
}

fn app_icon() -> image::ImageResult<egui::IconData> {
    let icon = image::load_from_memory_with_format(
        include_bytes!("../../../assets/app-icon.ico"),
        image::ImageFormat::Ico,
    )?
    .into_rgba8();
    let (width, height) = icon.dimensions();
    Ok(egui::IconData {
        rgba: icon.into_raw(),
        width,
        height,
    })
}

#[cfg(any(windows, target_os = "linux"))]
fn launch_dashboard(anchor: Option<[i32; 2]>) -> Result<(), Box<dyn std::error::Error>> {
    let installed = koba_local_ipc::installed::InstalledRuntime::locate()?;
    dashboard_window(
        installed.session()?,
        installed.preferences()?,
        anchor,
        None,
        false,
    )
}

#[cfg(windows)]
fn launch_tray_dashboard() -> Result<(), Box<dyn std::error::Error>> {
    let installed = koba_local_ipc::installed::InstalledRuntime::locate()?;
    dashboard_window(
        installed.session()?,
        installed.preferences()?,
        None,
        None,
        true,
    )
}

#[cfg(any(windows, target_os = "linux"))]
fn dashboard_window(
    session: Session,
    preferences: PreferenceChannel,
    anchor: Option<[i32; 2]>,
    image: Option<PathBuf>,
    tray_owned: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let executable = std::env::current_exe()?;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_app_id("production.koba.PCManager.Dashboard")
            .with_icon(app_icon()?)
            .with_inner_size([dashboard::WIDTH, 195.0])
            .with_resizable(false)
            .with_always_on_top()
            .with_active(image.is_none() && !tray_owned)
            .with_visible(!tray_owned)
            .with_decorations(false)
            .with_taskbar(false),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    let (report, result) = std::sync::mpsc::channel();
    let capture = image.map(|path| capture::Capture::new(path, report));
    let capturing = capture.is_some();
    eframe::run_native(
        "Koba PC Manager",
        options,
        Box::new(move |creation| {
            #[cfg(windows)]
            if let Some(anchor) = anchor {
                dashboard_windows::place(creation, anchor, None, None);
            }
            #[cfg(target_os = "linux")]
            let _ = anchor;
            let app = dashboard::Dashboard::connect(
                &creation.egui_ctx,
                &session,
                &preferences,
                executable,
                capture,
                anchor,
            );
            #[cfg(windows)]
            let app = if tray_owned {
                app.with_popup(dashboard_windows::Popup::prepare(creation)?)
            } else {
                app
            };
            Ok(Box::new(app))
        }),
    )?;
    if capturing {
        result.try_recv()??;
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn launch_dashboard(_: Option<[i32; 2]>) -> Result<(), Box<dyn std::error::Error>> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "The dashboard requires a desktop session host",
    )
    .into())
}

fn probe_preferences(channel: &PreferenceChannel) -> io::Result<()> {
    let mut observer = channel.observe(|| {})?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let state = tokio::time::timeout(Duration::from_secs(5), observer.changed()).await??;
            let snapshot = state.snapshot.ok_or_else(|| {
                io::Error::other(
                    state
                        .error
                        .unwrap_or_else(|| "missing preference snapshot".into()),
                )
            })?;
            println!("{snapshot:#?}");
            Ok(())
        })
}

fn probe(session: &Session, refresh: bool) -> io::Result<()> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(22), inspect(session, refresh)).await?
        })
}

async fn inspect(session: &Session, refresh: bool) -> io::Result<()> {
    let mut observer = session.observe(|| {})?;
    let mut requested = false;
    loop {
        match observer.changed().await? {
            ViewState::Observing {
                snapshot,
                refresh: state,
                health,
            } if !refresh || matches!(state, RefreshState::Finished(_)) => {
                println!("Runtime health: {health:?}");
                println!("{snapshot:#?}");
                if let RefreshState::Finished(result) = state
                    && result != RefreshResult::Completed
                {
                    return Err(io::Error::other(format!("refresh {result:?}")));
                }
                return Ok(());
            }
            ViewState::Observing {
                refresh: RefreshState::Idle,
                ..
            } if !requested => {
                if !observer.refresh() {
                    return Err(io::Error::other("could not queue refresh"));
                }
                requested = true;
            }
            ViewState::Offline(health) => return Err(io::Error::other(format!("{health:?}"))),
            ViewState::Failed(error) => return Err(io::Error::other(error)),
            _ => {}
        }
    }
}
