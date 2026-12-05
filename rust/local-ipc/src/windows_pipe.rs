use std::{
    ffi::{OsString, c_void},
    future::Future,
    io,
    mem::size_of,
    os::windows::{
        ffi::OsStringExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    path::PathBuf,
    ptr::{self, NonNull},
};

use tokio::net::windows::named_pipe::{
    ClientOptions, NamedPipeClient, NamedPipeServer, ServerOptions,
};
use tokio::task::JoinSet;
use windows_sys::Win32::{
    Foundation::{ERROR_PIPE_BUSY, HANDLE, LocalFree},
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
            SDDL_REVISION_1,
        },
        GetTokenInformation, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
    },
    System::{
        Pipes::GetNamedPipeServerProcessId,
        Threading::{
            GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        },
    },
};

pub async fn connect(endpoint: &str) -> io::Result<NamedPipeClient> {
    let pipe = connect_when_available(endpoint, |path| ClientOptions::new().open(path)).await?;
    let terminal_scoped = endpoint.starts_with("KobaProduction.PcManager.Session.");
    if terminal_scoped || endpoint.starts_with("KobaProduction.PcManager.Preferences.") {
        let expected = if endpoint.ends_with(".manager") {
            "koba-manager.exe"
        } else {
            "koba-session.exe"
        };
        return tokio::task::spawn_blocking(move || {
            authenticate_user_pipe(&pipe, expected, terminal_scoped)?;
            Ok(pipe)
        })
        .await
        .map_err(io::Error::other)?;
    }
    Ok(pipe)
}

#[allow(unsafe_code)]
fn authenticate_user_pipe(
    pipe: &NamedPipeClient,
    expected: &str,
    terminal_scoped: bool,
) -> io::Result<()> {
    let denied = || {
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted local pipe server",
        )
    };
    let mut pid = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 || pid == 0 {
        return Err(denied());
    }
    // Keep the process handle alive while verifying the installed image and token.
    let process = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if process.is_null() {
        return Err(denied());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(process) };
    let terminal = crate::installed::user_session(pid)?;
    if terminal_scoped && terminal != crate::installed::current_session()? {
        return Err(denied());
    }
    let mut image = vec![0_u16; 32_768];
    let mut length = image.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, image.as_mut_ptr(), &mut length)
    } == 0
    {
        return Err(denied());
    }
    let image = PathBuf::from(OsString::from_wide(&image[..length as usize]));
    let installed = crate::installed::installation_root()?
        .join("bin")
        .join(expected);
    if std::fs::canonicalize(image)? != std::fs::canonicalize(installed)?
        || user_sid(process.as_raw_handle())? != current_user_sid()?
    {
        return Err(denied());
    }
    Ok(())
}

pub(crate) async fn connect_when_available(
    endpoint: &str,
    open: impl Fn(&str) -> io::Result<NamedPipeClient>,
) -> io::Result<NamedPipeClient> {
    let path = format!(r"\\.\pipe\{endpoint}");
    let deadline = tokio::time::Instant::now() + crate::START_DEADLINE;
    loop {
        match open(&path) {
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) => {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "local pipe remained busy",
                    ));
                }
                let name = path.encode_utf16().chain([0]).collect::<Vec<_>>();
                tokio::task::spawn_blocking(move || available(&name, remaining))
                    .await
                    .map_err(io::Error::other)??;
            }
            other => return other,
        }
    }
}

#[allow(unsafe_code)]
fn available(name: &[u16], remaining: std::time::Duration) -> io::Result<()> {
    // Let NPFS wait for a server instance. Keep the NUL-terminated name alive until it returns.
    let ready = unsafe {
        windows_sys::Win32::System::Pipes::WaitNamedPipeW(
            name.as_ptr(),
            remaining.as_millis().max(1) as u32,
        )
    };
    if ready == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub struct UserPipeListener {
    path: String,
    dacl: Vec<u16>,
    waiting: NamedPipeServer,
}

impl UserPipeListener {
    pub fn bind(name: &str) -> io::Result<Self> {
        let user = current_user_sid()?;
        Self::bind_with_dacl(name, format!("D:P(A;;GA;;;{user})"))
    }

    pub fn bind_machine_diagnostics(name: &str) -> io::Result<Self> {
        let owner = current_user_sid()?;
        // Interactive clients can read and write data without gaining the pipe-instance right.
        Self::bind_with_dacl(
            name,
            format!("D:P(A;;GA;;;{owner})(A;;GA;;;SY)(A;;GA;;;BA)(A;;0x12008b;;;IU)"),
        )
    }

    fn bind_with_dacl(name: &str, descriptor: String) -> io::Result<Self> {
        crate::validate_endpoint(name)?;
        let path = format!(r"\\.\pipe\{name}");
        let dacl: Vec<u16> = descriptor.encode_utf16().chain([0]).collect();
        let waiting = create_pipe(&path, &dacl, true)?;
        Ok(Self {
            path,
            dacl,
            waiting,
        })
    }

    pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
        self.waiting.connect().await?;
        let next = create_pipe(&self.path, &self.dacl, false)?;
        Ok(std::mem::replace(&mut self.waiting, next))
    }

    pub async fn serve<F, Work>(mut self, peer_limit: usize, handler: F) -> io::Result<()>
    where
        F: Fn(NamedPipeServer) -> Work,
        Work: Future<Output = io::Result<()>> + Send + 'static,
    {
        let mut peers = JoinSet::new();
        loop {
            tokio::select! {
                connection = self.accept(), if peers.len() < peer_limit => {
                    peers.spawn(handler(connection?));
                }
                _ = peers.join_next(), if !peers.is_empty() => {}
            }
        }
    }
}

struct LocalAllocation(NonNull<c_void>);

impl Drop for LocalAllocation {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        // Both Win32 conversion routines return an allocation owned by LocalFree.
        unsafe { LocalFree(self.0.as_ptr()) };
    }
}

#[allow(unsafe_code)]
pub(crate) fn current_user_sid() -> io::Result<String> {
    user_sid(unsafe { GetCurrentProcess() })
}

#[allow(unsafe_code)]
fn user_sid(process: HANDLE) -> io::Result<String> {
    let mut token = ptr::null_mut();
    // The out parameter receives an owned handle on success.
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut length = 0;
    // A null buffer requests the required length without returning token contents.
    unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            ptr::null_mut(),
            0,
            &mut length,
        )
    };
    if !(size_of::<TOKEN_USER>() as u32..=4096).contains(&length) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid token user size",
        ));
    }
    let mut storage = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    let buffer = storage.as_mut_ptr().cast();
    // The backing buffer is aligned and at least length bytes. It stays live while the SID
    // pointer returned in TOKEN_USER is passed back to Win32.
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            buffer,
            length,
            &mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let mut sid = ptr::null_mut();
    let user = unsafe { &*storage.as_ptr().cast::<TOKEN_USER>() };
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let allocation =
        LocalAllocation(NonNull::new(sid.cast()).ok_or_else(io::Error::last_os_error)?);
    // On success the API returns a NUL-terminated UTF-16 SID owned by allocation.
    let end = (0..256)
        .find(|offset| unsafe { *sid.add(*offset) == 0 })
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid SID string"))?;
    let result = String::from_utf16(unsafe { std::slice::from_raw_parts(sid, end) })
        .map_err(io::Error::other);
    drop(allocation);
    result
}

#[allow(unsafe_code)]
fn create_pipe(path: &str, dacl: &[u16], first: bool) -> io::Result<NamedPipeServer> {
    let mut descriptor = ptr::null_mut();
    // dacl is a NUL-terminated SDDL string, built from the current token's SID.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            dacl.as_ptr(),
            SDDL_REVISION_1,
            &mut descriptor,
            ptr::null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let descriptor =
        LocalAllocation(NonNull::new(descriptor).ok_or_else(io::Error::last_os_error)?);
    let mut attributes = SECURITY_ATTRIBUTES {
        nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: descriptor.0.as_ptr(),
        bInheritHandle: 0,
    };
    // Win32 consumes the correctly sized attributes and descriptor during creation.
    unsafe {
        ServerOptions::new()
            .first_pipe_instance(first)
            .reject_remote_clients(true)
            .create_with_security_attributes_raw(path, ptr::from_mut(&mut attributes).cast())
    }
}
