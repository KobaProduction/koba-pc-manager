use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use koba_domain::RuntimeHealth;
use koba_local_ipc::installed::{InstalledRuntime, installation_root};
use tempfile::TempDir;
use windows::core::BSTR;

use crate::{machine, payload, restart, task};

pub fn install() -> io::Result<()> {
    let (root, stage) = staging()?;
    let _transaction = maintenance_lock("Transaction")?;
    let stage = stage.join("bin");
    let identity = payload::verify(&stage)?;
    let mut previous = Previous::open(&root)?;
    let mut swap = Swap::new(&root)?;
    let result = (|| {
        previous.quiesce()?;
        swap.park(&root)?;
        swap.activate(&stage, &root)?;
        let bin = root.join("bin");
        previous.machine.register(&bin, &identity)?;
        previous.task.register(&bin)?;
        if previous.task.start_console_session()? {
            wait_for_session(bin)?;
        }
        Ok(())
    })();
    finish(result, &mut previous, swap, &root)
}

fn wait_for_session(bin: PathBuf) -> io::Result<()> {
    let runtime = InstalledRuntime::at(bin)?;
    let session = runtime.session()?;
    let preferences = runtime.preferences()?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            tokio::time::timeout(Duration::from_secs(12), async {
                loop {
                    match session.check_health().await? {
                        RuntimeHealth::Ready => {
                            preferences.read().await?;
                            return Ok(());
                        }
                        RuntimeHealth::VersionMismatch => {
                            return Err(io::Error::other(
                                "system service and session have incompatible build identities",
                            ));
                        }
                        _ => tokio::time::sleep(Duration::from_millis(150)).await,
                    }
                }
            })
            .await
            .map_err(io::Error::other)?
        })
}

pub fn uninstall() -> io::Result<()> {
    let (root, _) = staging()?;
    let _transaction = maintenance_lock("Transaction")?;
    if !root.join("bin").join("koba-core.exe").is_file() {
        return Err(io::Error::other(
            "the Rust installation could not be located",
        ));
    }
    let mut previous = Previous::open(&root)?;
    let mut swap = Swap::new(&root)?;
    let result = (|| {
        previous.quiesce()?;
        swap.park(&root)?;
        previous.task.remove()?;
        previous.machine.remove()
    })();
    finish(result, &mut previous, swap, &root)
}

pub fn restart_runtime() -> io::Result<()> {
    let root = installation_root()?;
    let bin = root.join("bin");
    payload::directory(&bin)?;
    let current = std::env::current_exe()?.canonicalize()?;
    if current.parent() != Some(bin.canonicalize()?.as_path()) {
        return Err(io::Error::other(
            "runtime restart requires the installed maintenance helper",
        ));
    }
    let _lock = maintenance_lock("Maintenance")?;
    let _transaction = maintenance_lock("Transaction")?;
    let machine = machine::Host::connect()?;
    let task = task::Task::connect()?;
    if machine.snapshot(&bin)?.is_none() || task.snapshot()?.is_none() {
        return Err(io::Error::other(
            "the installed background components are incomplete",
        ));
    }
    let mut group = restart::Group::register(&[bin.join("koba-session.exe")])?;
    group.close_applications()?;
    let machine = machine.restart_existing();
    let session = task.start_console_session();
    machine?;
    if session? {
        wait_for_session(bin)?;
    }
    Ok(())
}

#[allow(unsafe_code)]
fn maintenance_lock(operation: &str) -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::{os::windows::io::FromRawHandle, ptr};
    use windows_sys::Win32::{
        Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
        System::Threading::CreateMutexW,
    };

    let name: Vec<_> = format!("Global\\KobaProduction.RedmibookManager.{operation}")
        .encode_utf16()
        .chain([0])
        .collect();
    let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    let busy = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    let handle = unsafe { std::os::windows::io::OwnedHandle::from_raw_handle(handle) };
    if busy {
        Err(io::Error::other(
            "Koba PC Manager maintenance is already running",
        ))
    } else {
        Ok(handle)
    }
}

fn finish(
    result: io::Result<()>,
    previous: &mut Previous,
    mut swap: Swap,
    root: &Path,
) -> io::Result<()> {
    if let Err(cause) = result {
        let rollback = previous.rollback(&mut swap, root);
        if let Err(rollback) = rollback {
            let recovery = swap.backup.keep();
            return Err(io::Error::other(format!(
                "{cause}; previous payload kept in {} after rollback error: {rollback}",
                recovery.display()
            )));
        }
        return Err(cause);
    }
    let backup = swap.backup.path().canonicalize()?;
    if backup.parent() != Some(&root.canonicalize()?) {
        let _ = swap.backup.keep();
        return Err(io::Error::other(
            "could not validate the retired payload location",
        ));
    }
    swap.backup.close()?;
    Ok(())
}

fn staging() -> io::Result<(PathBuf, PathBuf)> {
    let root = installation_root()?;
    payload::directory(&root)?;
    payload::directory(
        root.parent()
            .ok_or_else(|| io::Error::other("no installation parent"))?,
    )?;
    let executable = std::env::current_exe()?;
    let setup = executable
        .parent()
        .ok_or_else(|| io::Error::other("no staging directory"))?;
    payload::directory(setup)?;
    let valid_name = setup
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_prefix(".setup-"))
        .and_then(|name| name.split_once('-'))
        .is_some_and(|(pid, tick)| pid.parse::<u32>().is_ok() && tick.parse::<u64>().is_ok());
    if !valid_name
        || setup.canonicalize()?.parent() != Some(root.canonicalize()?.as_path())
        || executable.file_name() != Some(std::ffi::OsStr::new("Koba PC Manager Maintenance.exe"))
    {
        return Err(io::Error::other(
            "setup is outside the protected installation directory",
        ));
    }
    Ok((root, setup.to_owned()))
}

struct Previous {
    machine: machine::Host,
    task: task::Task,
    machine_before: Option<machine::Previous>,
    task_before: Option<BSTR>,
    group: restart::Group,
    touched: bool,
}

impl Previous {
    fn open(root: &Path) -> io::Result<Self> {
        let machine = machine::Host::connect()?;
        let task = task::Task::connect()?;
        let machine_before = machine.snapshot(&root.join("bin"))?;
        let task_before = task.snapshot()?;
        let group = restart::Group::register(&payload::binaries(root)?)?;
        Ok(Self {
            machine,
            task,
            machine_before,
            task_before,
            group,
            touched: false,
        })
    }

    fn quiesce(&mut self) -> io::Result<()> {
        self.touched = true;
        self.task.disable()?;
        self.machine.stop()?;
        self.group.close_applications()
    }

    fn rollback(&mut self, swap: &mut Swap, root: &Path) -> io::Result<()> {
        if !self.touched {
            return Ok(());
        }
        if swap.activated {
            self.task.disable()?;
            let mut replacement = restart::Group::register(&payload::binaries(root)?)?;
            replacement.close_applications()?;
        }
        self.machine.stop()?;
        swap.restore(root)?;
        let machine = self.machine.restore(self.machine_before.as_ref());
        let task = self.task.restore(self.task_before.as_ref());
        let apps = self.group.restore();
        machine.and(task).and(apps)
    }
}

struct Swap {
    backup: TempDir,
    moved: Vec<PathBuf>,
    activated: bool,
}

impl Swap {
    fn new(root: &Path) -> io::Result<Self> {
        let root_path = root.canonicalize()?;
        let backup = tempfile::Builder::new()
            .prefix(".previous-")
            .tempdir_in(root)?;
        if backup.path().canonicalize()?.parent() != Some(root_path.as_path()) {
            let _ = backup.keep();
            return Err(io::Error::other(
                "previous payload directory escaped the installation root",
            ));
        }
        Ok(Self {
            backup,
            moved: Vec::new(),
            activated: false,
        })
    }

    fn park(&mut self, root: &Path) -> io::Result<()> {
        for path in payload::movable(root)? {
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("missing payload name"))?;
            fs::rename(&path, self.backup.path().join(name))?;
            self.moved.push(path);
        }
        Ok(())
    }

    fn activate(&mut self, stage: &Path, root: &Path) -> io::Result<()> {
        fs::rename(stage, root.join("bin"))?;
        self.activated = true;
        Ok(())
    }

    fn restore(&mut self, root: &Path) -> io::Result<()> {
        if self.activated {
            fs::rename(root.join("bin"), self.backup.path().join("failed-bin"))?;
        }
        for path in self.moved.drain(..).rev() {
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("missing payload name"))?;
            fs::rename(self.backup.path().join(name), path)?;
        }
        Ok(())
    }
}
