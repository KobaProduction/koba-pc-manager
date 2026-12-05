use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU8, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, SystemTime},
};

use eframe::egui::{self, Context, Ui};
use koba_local_ipc::installed::InstalledRuntime;
use reqwest::{Url, blocking::Client, redirect};
use serde::Deserialize;
use sha2::{Digest, Sha256};
#[cfg(windows)]
use std::os::windows::{
    ffi::OsStrExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::WAIT_OBJECT_0,
    Storage::FileSystem::FILE_SHARE_READ,
    System::Threading::{GetExitCodeProcess, INFINITE, WaitForSingleObject},
    UI::{
        Shell::{SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW},
        WindowsAndMessaging::SW_SHOWNORMAL,
    },
};

use crate::presentation::{Locale, apply_appearance, apply_style, apply_theme, device_card};

const RELEASES: &str = "https://api.github.com/repositories/1407669664/releases?per_page=100";
const FEED_LIMIT: u64 = 1_048_576;
const PACKAGE_LIMIT: u64 = 256 * 1024 * 1024;
const ONE_DAY: Duration = Duration::from_secs(86_400);

pub struct Panel {
    installed: [u32; 3],
    current: Status,
    pending: Option<Pending>,
    error: Option<Operation>,
}

enum Status {
    Idle,
    Current,
    Available(Release),
    Downloaded(DownloadedInstaller),
    InstallerFinished,
}

struct Pending {
    operation: Operation,
    events: mpsc::Receiver<io::Result<Option<Status>>>,
    progress: Option<Arc<AtomicU8>>,
}

#[derive(Clone, Copy)]
enum Operation {
    Check,
    Download,
    Install,
}

impl Operation {
    fn error(self, locale: Locale) -> &'static str {
        match self {
            Self::Check => locale.text("Update check failed", "Не удалось проверить обновления"),
            Self::Download => locale.text("Download failed", "Не удалось скачать обновление"),
            Self::Install => locale.text("Installation was interrupted", "Установка прервана"),
        }
    }
}

#[derive(Clone)]
struct Release {
    version: String,
    asset: Option<Asset>,
}

#[derive(Clone)]
struct Asset {
    name: String,
    url: Url,
    bytes: u64,
    checksum: String,
}

#[derive(Clone)]
struct DownloadedInstaller {
    file: PathBuf,
    asset: Asset,
    version: String,
}

impl Panel {
    pub fn new(installed: &str) -> Option<Self> {
        Some(Self {
            installed: version(installed)?,
            current: Status::Idle,
            pending: None,
            error: None,
        })
    }

    pub fn show(&mut self, ui: &mut Ui, locale: Locale) {
        self.finish();
        device_card(ui, |ui| {
            egui::Sides::new().shrink_left().wrap().show(
                ui,
                |ui| ui.strong(locale.text("Updates", "Обновления")),
                |ui| {
                    if ui
                        .add_enabled(
                            self.pending.is_none(),
                            egui::Button::new(
                                locale.text("Check for updates", "Проверить обновления"),
                            ),
                        )
                        .clicked()
                    {
                        self.start_check(ui.ctx());
                    }
                    let (space, _) =
                        ui.allocate_exact_size(egui::vec2(18.0, 18.0), egui::Sense::hover());
                    if self.pending.is_some() {
                        egui::Spinner::new().paint_at(ui, space.shrink(2.0));
                    }
                },
            );
            match &self.current {
                Status::Idle => {}
                Status::Current => {
                    ui.label(locale.text("You're up to date", "Установлена актуальная версия"));
                }
                Status::Available(release) => {
                    let label = format!("{} {}", locale.text("Version", "Версия"), release.version);
                    if let Some(asset) = release.asset.clone() {
                        let version = release.version.clone();
                        egui::Sides::new().shrink_left().wrap().show(
                            ui,
                            |ui| ui.label(&label),
                            |ui| {
                                if ui
                                    .add_enabled(
                                        self.pending.is_none(),
                                        egui::Button::new(locale.text("Download", "Скачать")),
                                    )
                                    .clicked()
                                {
                                    let progress = Arc::new(AtomicU8::new(0));
                                    let notifier = progress.clone();
                                    let context = ui.ctx().clone();
                                    self.start(
                                        ui.ctx(),
                                        Operation::Download,
                                        Some(progress),
                                        move || {
                                            download_to(
                                                &cache()?,
                                                asset,
                                                version,
                                                &notifier,
                                                &context,
                                            )
                                            .map(|file| Some(Status::Downloaded(file)))
                                        },
                                    );
                                }
                            },
                        );
                    } else {
                        ui.label(label);
                        ui.weak(locale.text(
                            "An installer for this PC is unavailable",
                            "Установщик для этого компьютера недоступен",
                        ));
                    }
                }
                Status::Downloaded(file) => {
                    let file = file.clone();
                    egui::Sides::new().shrink_left().wrap().show(
                        ui,
                        |ui| ui.label(locale.text("Ready to install", "Готово к установке")),
                        |ui| {
                            if ui
                                .add_enabled(
                                    self.pending.is_none(),
                                    egui::Button::new(locale.text("Install", "Установить")),
                                )
                                .clicked()
                            {
                                self.start(ui.ctx(), Operation::Install, None, move || {
                                    install(&file)?;
                                    Ok(Some(Status::InstallerFinished))
                                });
                            }
                        },
                    );
                }
                Status::InstallerFinished => {
                    ui.label(locale.text("Installation complete", "Установка завершена"));
                }
            }
            if let Some(error) = self.error {
                ui.label(error.error(locale));
            }
            if let Some(progress) = self
                .pending
                .as_ref()
                .and_then(|work| work.progress.as_ref())
            {
                let progress = f32::from(progress.load(Ordering::Relaxed)) / 100.0;
                ui.add(egui::ProgressBar::new(progress).show_percentage());
            }
        });
    }

    pub(crate) fn start_check(&mut self, context: &Context) {
        if self.pending.is_some() {
            return;
        }
        let installed = self.installed;
        self.start(context, Operation::Check, None, move || {
            check(installed, false)
        });
    }

    fn start(
        &mut self,
        context: &Context,
        operation: Operation,
        progress: Option<Arc<AtomicU8>>,
        job: impl FnOnce() -> io::Result<Option<Status>> + Send + 'static,
    ) {
        self.error = None;
        let context = context.clone();
        let (sender, events) = mpsc::sync_channel(1);
        match thread::Builder::new()
            .name("koba-update".into())
            .spawn(move || {
                let _ = sender.send(job());
                context.request_repaint();
            }) {
            Ok(_) => {
                self.pending = Some(Pending {
                    operation,
                    events,
                    progress,
                })
            }
            Err(_) => self.error = Some(operation),
        }
    }

    fn finish(&mut self) {
        let Some(pending) = &self.pending else { return };
        match pending.events.try_recv() {
            Ok(Ok(Some(Status::Available(release))))
                if matches!(&self.current,
                    Status::Downloaded(file) if release.asset.as_ref().is_some_and(|asset|
                        asset.checksum == file.asset.checksum && asset.name == file.asset.name
                    )
                ) => {}
            Ok(Ok(Some(status))) => self.current = status,
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                self.error = Some(pending.operation);
                if matches!(pending.operation, Operation::Install)
                    && matches!(
                        error.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                    )
                    && let Status::Downloaded(downloaded) = &self.current
                {
                    self.current = Status::Available(Release {
                        version: downloaded.version.clone(),
                        asset: Some(downloaded.asset.clone()),
                    });
                    self.error = Some(Operation::Download);
                }
            }
            Err(mpsc::TryRecvError::Disconnected) => self.error = Some(pending.operation),
            Err(mpsc::TryRecvError::Empty) => return,
        }
        self.pending = None;
    }
}

fn check(installed: [u32; 3], daily: bool) -> io::Result<Option<Status>> {
    let root = cache()?;
    check_at(&root, installed, daily, find_update)
}

fn check_at(
    root: &Path,
    installed: [u32; 3],
    daily: bool,
    fetch: impl FnOnce([u32; 3]) -> io::Result<Option<Release>>,
) -> io::Result<Option<Status>> {
    fs::create_dir_all(root)?;
    let lease = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(root.join("check.lock"))?;
    let owns_lease = match lease.try_lock() {
        Ok(()) => true,
        Err(std::fs::TryLockError::WouldBlock) if daily => return Ok(None),
        Err(std::fs::TryLockError::WouldBlock) => false,
        Err(std::fs::TryLockError::Error(error)) => return Err(error),
    };
    let history = root.join("last-checked");
    if daily
        && fs::metadata(&history)
            .and_then(|info| info.modified())
            .ok()
            .and_then(|modified| SystemTime::now().duration_since(modified).ok())
            .is_some_and(|age| age < ONE_DAY)
    {
        return Ok(None);
    }
    let status = fetch(installed)?.map_or(Status::Current, Status::Available);
    if owns_lease {
        fs::write(history, b"checked\n")?;
    }
    Ok(Some(status))
}

pub fn background_notice() -> Result<(), Box<dyn std::error::Error>> {
    let runtime = InstalledRuntime::locate()?;
    let Some(installed) = version(&runtime.identity.version) else {
        return Ok(());
    };
    let Some(Status::Available(release)) = check(installed, true)? else {
        return Ok(());
    };
    if release.asset.is_none() {
        return Ok(());
    }
    let preferences = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(runtime.preferences()?.read())?
        .snapshot;
    let Some(preferences) = preferences.filter(|snapshot| snapshot.check_updates) else {
        return Ok(());
    };
    let viewport = egui::ViewportBuilder::default()
        .with_app_id("production.koba.PCManager.UpdateNotice")
        .with_inner_size([340.0, 115.0])
        .with_decorations(false)
        .with_resizable(false)
        .with_always_on_top()
        .with_active(false)
        .with_taskbar(false);
    eframe::run_native(
        "Koba PC Manager",
        eframe::NativeOptions {
            viewport,
            renderer: eframe::Renderer::Glow,
            ..Default::default()
        },
        Box::new(move |creation| {
            apply_appearance(&creation.egui_ctx);
            apply_theme(&creation.egui_ctx, preferences.theme);
            apply_style(&creation.egui_ctx, preferences.classic_design);
            Ok(Box::new(Notice {
                locale: Locale::system().with_preference(preferences.language),
                version: release.version,
                until: std::time::Instant::now() + Duration::from_secs(12),
            }))
        }),
    )?;
    Ok(())
}

struct Notice {
    locale: Locale,
    version: String,
    until: std::time::Instant,
}

impl eframe::App for Notice {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        let locale = self.locale;
        egui::CentralPanel::default().show(ui, |ui| {
            ui.strong("Koba PC Manager");
            ui.label(format!(
                "{} {}",
                locale.text("Update available", "Доступно обновление"),
                self.version
            ));
            ui.horizontal(|ui| {
                if ui
                    .button(locale.text("Open updates", "Открыть обновления"))
                    .clicked()
                    && std::env::current_exe().ok().is_some_and(|path| {
                        std::process::Command::new(path)
                            .arg("--updates")
                            .spawn()
                            .is_ok()
                    })
                {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                if ui.button(locale.text("Close", "Закрыть")).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });
        });
        let left = self
            .until
            .saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            ui.ctx().request_repaint_after(left);
        }
    }
}

#[derive(Deserialize)]
struct ReleaseRecord {
    tag_name: String,
    html_url: Url,
    draft: bool,
    prerelease: bool,
    assets: Vec<AssetRecord>,
}

#[derive(Deserialize)]
struct AssetRecord {
    name: String,
    browser_download_url: Url,
    digest: Option<String>,
    size: u64,
}

fn find_update(installed: [u32; 3]) -> io::Result<Option<Release>> {
    let response = client(Duration::from_secs(10))?
        .get(RELEASES)
        .header("Accept", "application/vnd.github+json")
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(io::Error::other)?;
    let mut bytes = Vec::new();
    response.take(FEED_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > FEED_LIMIT {
        return Err(io::Error::other("GitHub release feed exceeds size limit"));
    }
    let releases: Vec<ReleaseRecord> = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    let latest = releases
        .into_iter()
        .filter_map(|release| {
            if release.draft || release.prerelease || !trusted_release(&release.html_url) {
                return None;
            }
            let version = version(&release.tag_name)?;
            Some((version, release))
        })
        .max_by_key(|(version, _)| *version);
    let Some((latest, release)) = latest else {
        return Err(io::Error::other(
            "GitHub has no compatible release information",
        ));
    };
    if latest <= installed {
        return Ok(None);
    }
    let label = format!("{}.{}.{}", latest[0], latest[1], latest[2]);
    Ok(Some(Release {
        asset: select_asset(&release, &label),
        version: label,
    }))
}

fn select_asset(release: &ReleaseRecord, label: &str) -> Option<Asset> {
    let platform = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => return None,
    };
    let names = package_names(label, platform)?;
    names.into_iter().find_map(|name| {
        let asset = release.assets.iter().find(|asset| asset.name == name)?;
        let url = &asset.browser_download_url;
        let expected = format!("/releases/download/{}/{name}", release.tag_name);
        if !trusted_release(url)
            || !url.path().ends_with(&expected)
            || !(1..=PACKAGE_LIMIT).contains(&asset.size)
        {
            return None;
        }
        let checksum = asset.digest.as_deref()?.strip_prefix("sha256:")?;
        if checksum.len() != 64 || !checksum.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        Some(Asset {
            name,
            url: url.clone(),
            bytes: asset.size,
            checksum: checksum.to_ascii_lowercase(),
        })
    })
}

#[cfg(windows)]
fn package_names(label: &str, platform: &str) -> Option<Vec<String>> {
    let native = if platform == "arm64" {
        "aarch64"
    } else {
        platform
    };
    Some(vec![
        format!("KobaPCManager-{label}-{native}.exe"),
        format!("RedmibookManager-{label}-{platform}.exe"),
        format!("RedmibookManager-{label}-Windows-{platform}.exe"),
    ])
}

#[cfg(target_os = "linux")]
fn package_names(label: &str, platform: &str) -> Option<Vec<String>> {
    let installed = InstalledRuntime::locate().ok()?;
    let stored = fs::read_to_string(installed.bin.join("package-format")).ok()?;
    let extension = match stored.trim() {
        "deb" => "deb",
        "rpm" => "rpm",
        _ => return None,
    };
    let native = if platform == "arm64" {
        "aarch64"
    } else {
        platform
    };
    Some(vec![
        format!("KobaPCManager-{label}-{native}.{extension}"),
        format!("KobaPCManager-{label}-Linux-{platform}.{extension}"),
        format!("RedmibookManager-{label}-Linux-{platform}.{extension}"),
    ])
}

fn version(text: &str) -> Option<[u32; 3]> {
    let plain = text.strip_prefix('v').unwrap_or(text);
    let parts: Vec<_> = plain
        .split('.')
        .map(|value| {
            if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
                None
            } else {
                value.parse().ok()
            }
        })
        .collect::<Option<_>>()?;
    parts.try_into().ok()
}

fn trusted_release(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str() == Some("github.com")
        && url.username().is_empty()
        && url.password().is_none()
        && url.port().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && [
            "/KobaProduction/koba-pc-manager/releases/",
            "/KobaProduction/redmibook-manager/releases/",
        ]
        .iter()
        .any(|prefix| url.path().starts_with(prefix))
}

fn client(deadline: Duration) -> io::Result<Client> {
    Client::builder()
        .user_agent("KobaPCManager")
        .timeout(deadline)
        .connect_timeout(Duration::from_secs(10))
        .redirect(redirect::Policy::custom(|attempt| {
            let url = attempt.url();
            if attempt.previous().len() >= 4
                || url.scheme() != "https"
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some()
                || !matches!(
                    url.host_str(),
                    Some(
                        "release-assets.githubusercontent.com"
                            | "objects.githubusercontent.com"
                            | "github-releases.githubusercontent.com"
                    )
                )
            {
                return attempt.stop();
            }
            attempt.follow()
        }))
        .build()
        .map_err(io::Error::other)
}

fn cache() -> io::Result<PathBuf> {
    Ok(InstalledRuntime::locate()?
        .settings_directory
        .join("cache")
        .join("updates"))
}

fn download_to(
    root: &Path,
    asset: Asset,
    version: String,
    progress: &AtomicU8,
    context: &Context,
) -> io::Result<DownloadedInstaller> {
    let root = root.join(&asset.checksum);
    fs::create_dir_all(&root)?;
    let file = root.join(&asset.name);
    let mut staged = tempfile::NamedTempFile::new_in(&root)?;
    let mut response = client(Duration::from_secs(300))?
        .get(asset.url.clone())
        .send()
        .and_then(|response| response.error_for_status())
        .map_err(io::Error::other)?;
    if !response.status().is_success() {
        return Err(io::Error::other("package download rejected"));
    }
    checked_copy(&asset, &mut response, |chunk, received| {
        staged.write_all(chunk)?;
        let percent = (received * 100 / asset.bytes) as u8;
        if progress.swap(percent, Ordering::Relaxed) != percent {
            context.request_repaint();
        }
        Ok(())
    })?;
    staged.as_file().sync_all()?;
    staged.persist(&file).map_err(|error| error.error)?;
    Ok(DownloadedInstaller {
        file,
        asset,
        version,
    })
}

fn checked_copy(
    asset: &Asset,
    input: &mut impl Read,
    mut consume: impl FnMut(&[u8], u64) -> io::Result<()>,
) -> io::Result<()> {
    let mut hash = Sha256::new();
    let mut count = 0;
    let mut buffer = [0; 65_536];
    loop {
        let length = input.read(&mut buffer)?;
        if length == 0 {
            break;
        }
        count += length as u64;
        if count > asset.bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "package is larger than published",
            ));
        }
        hash.update(&buffer[..length]);
        consume(&buffer[..length], count)?;
    }
    if count != asset.bytes || format!("{:x}", hash.finalize()) != asset.checksum {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "package size or digest does not match the release",
        ));
    }
    Ok(())
}

fn install(download: &DownloadedInstaller) -> io::Result<()> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(windows)]
    options.share_mode(FILE_SHARE_READ);
    let mut verified: File = options.open(&download.file)?;
    checked_copy(&download.asset, &mut verified, |_, _| Ok(()))?;
    launch_installer(download, verified)
}

#[cfg(windows)]
#[allow(unsafe_code)]
fn launch_installer(download: &DownloadedInstaller, verified: File) -> io::Result<()> {
    let executable = download
        .file
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let runas = "runas".encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut launch = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC,
        lpVerb: runas.as_ptr(),
        lpFile: executable.as_ptr(),
        nShow: SW_SHOWNORMAL,
        ..Default::default()
    };
    // Keep the verified file locked through elevated process creation.
    if unsafe { ShellExecuteExW(&mut launch) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if launch.hProcess.is_null() {
        return Err(io::Error::other("installer process handle is unavailable"));
    }
    let process = unsafe { OwnedHandle::from_raw_handle(launch.hProcess) };
    drop(verified);
    if unsafe { WaitForSingleObject(process.as_raw_handle(), INFINITE) } != WAIT_OBJECT_0 {
        return Err(io::Error::last_os_error());
    }
    let mut exit = 0;
    if unsafe { GetExitCodeProcess(process.as_raw_handle(), &mut exit) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if exit == 0 {
        Ok(())
    } else {
        Err(io::Error::other("the Windows installer did not complete"))
    }
}

#[cfg(target_os = "linux")]
fn launch_installer(download: &DownloadedInstaller, _verified: File) -> io::Result<()> {
    let status = std::process::Command::new("/usr/bin/pkexec")
        .arg("--disable-internal-agent")
        .arg("/usr/lib/koba-pc-manager/koba-maintenance")
        .arg("--install-verified")
        .arg(&download.file)
        .arg(&download.asset.checksum)
        .arg(download.asset.bytes.to_string())
        .status()
        .map_err(io::Error::other)?;
    match status.code() {
        Some(0) => Ok(()),
        Some(3) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the downloaded package changed",
        )),
        _ => Err(io::Error::other(
            "the Linux package installation did not complete",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_install_keeps_the_download_and_changed_file_can_be_downloaded_again() {
        let mut panel = Panel::new("1.2.11").unwrap();
        panel.current = Status::Downloaded(DownloadedInstaller {
            file: PathBuf::from("fixture"),
            asset: Asset {
                name: "fixture".into(),
                url: Url::parse("https://example.com/fixture").unwrap(),
                bytes: 42,
                checksum: "ab".repeat(32),
            },
            version: "1.2.12".into(),
        });
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::InvalidData] {
            let (completion, events) = mpsc::channel();
            panel.pending = Some(Pending {
                operation: Operation::Install,
                events,
                progress: None,
            });
            completion.send(Err(kind.into())).unwrap();
            panel.finish();
            assert!(panel.pending.is_none());
            match kind {
                io::ErrorKind::PermissionDenied => {
                    assert!(matches!(panel.current, Status::Downloaded(_)));
                    assert!(matches!(panel.error, Some(Operation::Install)));
                }
                _ => assert!(matches!(panel.current, Status::Available(_))),
            }
        }
    }

    #[test]
    fn manual_check_returns_a_result_while_daily_check_holds_the_lock() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let lease = File::create(directory.path().join("check.lock"))?;
        lease.lock()?;

        assert!(
            check_at(directory.path(), [1, 2, 10], true, |_| {
                panic!("a duplicate daily check must not contact the release feed")
            })?
            .is_none()
        );
        let status = check_at(directory.path(), [1, 2, 10], false, |installed| {
            assert_eq!(installed, [1, 2, 10]);
            Ok(None)
        })?;
        assert!(matches!(status, Some(Status::Current)));
        Ok(())
    }

    #[cfg(all(windows, target_arch = "x86_64"))]
    #[test]
    #[ignore = "downloads a public Windows release from GitHub"]
    fn published_windows_update_download_is_verified_before_install() -> io::Result<()> {
        let directory = tempfile::tempdir()?;
        let Some(Status::Available(release)) =
            check_at(directory.path(), [1, 2, 10], false, find_update)?
        else {
            panic!("expected a public release newer than 1.2.10");
        };
        let asset = release.asset.expect("matching Windows x64 installer");
        assert!(asset.name.ends_with("-x86_64.exe"));
        let progress = AtomicU8::new(0);
        let download = download_to(
            directory.path(),
            asset,
            release.version.clone(),
            &progress,
            &Context::default(),
        )?;
        assert_eq!(progress.load(Ordering::Relaxed), 100);
        assert_eq!(download.file.metadata()?.len(), download.asset.bytes);
        assert!(find_update(version(&release.version).unwrap())?.is_none());

        OpenOptions::new()
            .append(true)
            .open(&download.file)?
            .write_all(&[0])?;
        assert_eq!(
            install(&download).unwrap_err().to_string(),
            "package is larger than published"
        );
        println!(
            "Verified {0} ({1} bytes)",
            download.asset.name, download.asset.bytes
        );
        Ok(())
    }
}
