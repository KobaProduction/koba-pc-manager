//! Windows machine diagnostics with explicit named-pipe server authentication.

use std::{io, num::NonZeroU32, os::windows::io::AsRawHandle, ptr, sync::Arc};

use koba_domain::{
    BuildIdentity, Observation,
    controls::{Control, FirmwareCommand, Outcome},
    device_profile::DeviceProfile,
    firmware::FirmwareObservations,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::{
    io::AsyncWriteExt,
    net::windows::named_pipe::{NamedPipeClient, NamedPipeServer},
    sync::Mutex,
    time::timeout,
};
use tokio_util::codec::FramedRead;
use windows_service::{
    service::{ServiceAccess, ServiceState},
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    Storage::FileSystem::{
        CreateFileW, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ, FILE_WRITE_DATA, OPEN_EXISTING,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT,
    },
    System::{
        Pipes::{GetNamedPipeClientSessionId, GetNamedPipeServerProcessId},
        RemoteDesktop::WTSGetActiveConsoleSessionId,
    },
};

use crate::{
    REFRESH_DEADLINE, START_DEADLINE, bounded,
    controls::{Reply, Request, WireControl, command_frame, reply_frame},
    next_frame,
    windows_pipe::{UserPipeListener, connect_when_available},
    wire::{
        FrameCodec, STATUS_FRAME_LIMIT, WireIdentity, WireProfile, charge_limit,
        firmware_observation, firmware_status, invalid, observed, performance, performance_code,
        send_json,
    },
};

pub const SERVICE_NAME: &str = "RedmibookManager";
const SERVICE_PIPE: &str = "KobaProduction.PcManager.Rust.Machine";
const PROFILE_FRAME_LIMIT: usize = 8_192;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MachineIdentity {
    pub build: BuildIdentity,
    pub pid: NonZeroU32,
}

#[derive(Clone, Copy)]
pub enum MachineClient {
    Installed,
    Development(NonZeroU32),
}

impl MachineClient {
    pub async fn change_guarded(
        self,
        expected: &BuildIdentity,
        command: FirmwareCommand,
        authorized: impl FnOnce() -> bool,
    ) -> io::Result<Outcome> {
        let frame = command_frame(expected, WireControl::from(Control::Firmware(command)))?;
        let (mut pipe, _) = bounded(self.connect()).await?;
        if !authorized() {
            return Ok(Outcome::Denied);
        }
        bounded(pipe.write_all(&frame)).await?;
        let mut reader = FramedRead::new(pipe, FrameCodec(STATUS_FRAME_LIMIT));
        let frame = timeout(REFRESH_DEADLINE, next_frame(&mut reader)).await??;
        Reply::decode(&frame, expected)
    }

    async fn connect(self) -> io::Result<(NamedPipeClient, NonZeroU32)> {
        let endpoint = match self {
            Self::Installed => SERVICE_PIPE.to_owned(),
            Self::Development(pid) => development_endpoint(pid),
        };
        let pipe = connect_when_available(&endpoint, open_diagnostics).await?;
        let expected = match self {
            Self::Installed => tokio::task::spawn_blocking(installed_service_pid)
                .await
                .map_err(io::Error::other)??,
            Self::Development(pid) => pid,
        };
        authenticate_pipe(&pipe, expected)?;
        Ok((pipe, expected))
    }

    pub async fn identity(self) -> io::Result<MachineIdentity> {
        bounded(async {
            let (mut pipe, pid) = self.connect().await?;
            pipe.write_all(b"RMB/1 PING\n").await?;
            let mut reader = FramedRead::new(pipe, FrameCodec(STATUS_FRAME_LIMIT));
            parse_ping(&next_frame(&mut reader).await?, pid)
        })
        .await
    }

    pub async fn profile(self, expected: &BuildIdentity) -> io::Result<DeviceProfile> {
        bounded(async {
            let (mut pipe, pid) = self.connect().await?;
            pipe.write_all(b"RMB/1 PROFILE\n").await?;
            let mut reader = FramedRead::new(pipe, FrameCodec(PROFILE_FRAME_LIMIT));
            let reply: ProfileReply =
                serde_json::from_str(&next_frame(&mut reader).await?).map_err(invalid)?;
            reply.peer.verify(pid, expected)?;
            reply
                .profile
                .map(DeviceProfile::from)
                .ok_or_else(|| io::Error::other("machine profile unavailable"))
        })
        .await
    }

    pub async fn firmware(self, expected: &BuildIdentity) -> io::Result<FirmwareObservations> {
        let (mut pipe, pid) = bounded(self.connect()).await?;
        let request = format!("RMB/1 FIRMWARE {} {}\n", expected.version, expected.build);
        bounded(pipe.write_all(request.as_bytes())).await?;
        let mut reader = FramedRead::new(pipe, FrameCodec(PROFILE_FRAME_LIMIT));
        let frame = timeout(REFRESH_DEADLINE, next_frame(&mut reader)).await??;
        let reply: FirmwareReply = serde_json::from_str(&frame).map_err(invalid)?;
        reply.peer.verify(pid, expected)?;
        match reply.data {
            FirmwareResult::Ready(firmware) => Ok(firmware.into()),
            FirmwareResult::Busy => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "firmware read already in progress",
            )),
            FirmwareResult::TimedOut => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "firmware read did not return before the deadline",
            )),
            FirmwareResult::Failed => Err(io::Error::other("firmware diagnostics failed")),
            FirmwareResult::Incompatible => Err(invalid("incompatible firmware request")),
        }
    }
}

fn development_endpoint(pid: NonZeroU32) -> String {
    format!("{SERVICE_PIPE}.Dev.{pid}")
}

fn installed_service_pid() -> io::Result<NonZeroU32> {
    let manager = ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)
        .map_err(io::Error::other)?;
    let service = manager
        .open_service(SERVICE_NAME, ServiceAccess::QUERY_STATUS)
        .map_err(io::Error::other)?;
    let status = service.query_status().map_err(io::Error::other)?;
    if status.current_state != ServiceState::Running {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "machine service is not running",
        ));
    }
    status
        .process_id
        .and_then(NonZeroU32::new)
        .ok_or_else(|| invalid("invalid machine service PID"))
}

#[allow(unsafe_code)]
fn open_diagnostics(path: &str) -> io::Result<NamedPipeClient> {
    let path: Vec<u16> = path.encode_utf16().chain([0]).collect();
    // The local path and flags match the server's byte-mode, overlapped transport.
    // Ask for FILE_WRITE_DATA directly to avoid requiring the pipe-instance right.
    let handle = unsafe {
        CreateFileW(
            path.as_ptr(),
            FILE_GENERIC_READ | FILE_WRITE_DATA,
            0,
            ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
            ptr::null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // The successfully opened handle is owned by the Tokio client after this call.
    unsafe { NamedPipeClient::from_raw_handle(handle) }
}

#[allow(unsafe_code)]
fn authenticate_pipe(pipe: &NamedPipeClient, expected: NonZeroU32) -> io::Result<()> {
    let mut actual = 0;
    // The pipe handle is live and the output points to a writable Windows DWORD.
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut actual) } == 0 {
        return Err(io::Error::last_os_error());
    }
    if actual != expected.get() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unexpected machine pipe server",
        ));
    }
    Ok(())
}

fn parse_ping(line: &str, pid: NonZeroU32) -> io::Result<MachineIdentity> {
    match line.split(' ').collect::<Vec<_>>().as_slice() {
        ["RMB/1", "PONG", version, build, server] if server.parse::<NonZeroU32>() == Ok(pid) => {
            Ok(MachineIdentity {
                build: BuildIdentity {
                    version: (*version).into(),
                    build: (*build).into(),
                },
                pid,
            })
        }
        _ => Err(invalid("invalid machine status frame")),
    }
}

pub struct MachineServer {
    listener: UserPipeListener,
    identity: Arc<BuildIdentity>,
    mutate: Option<Mutation>,
    firmware_slot: Arc<Mutex<()>>,
}

type Mutation = Arc<dyn Fn(FirmwareCommand) -> Outcome + Send + Sync>;
type FirmwareRead = Arc<dyn Fn() -> io::Result<FirmwareObservations> + Send + Sync>;

impl MachineServer {
    pub fn bind_installed(identity: BuildIdentity) -> io::Result<Self> {
        Ok(Self {
            listener: UserPipeListener::bind_machine_diagnostics(SERVICE_PIPE)?,
            identity: Arc::new(identity),
            mutate: None,
            firmware_slot: Arc::new(Mutex::new(())),
        })
    }

    pub fn bind_development(identity: BuildIdentity) -> io::Result<Self> {
        let pid = NonZeroU32::new(std::process::id())
            .ok_or_else(|| invalid("invalid development PID"))?;
        Ok(Self {
            listener: UserPipeListener::bind(&development_endpoint(pid))?,
            identity: Arc::new(identity),
            mutate: None,
            firmware_slot: Arc::new(Mutex::new(())),
        })
    }

    pub fn with_mutations(
        mut self,
        mutate: impl Fn(FirmwareCommand) -> Outcome + Send + Sync + 'static,
    ) -> Self {
        self.mutate = Some(Arc::new(mutate));
        self
    }

    pub fn firmware_slot(&self) -> Arc<Mutex<()>> {
        self.firmware_slot.clone()
    }

    pub async fn run(
        self,
        profile: fn() -> io::Result<DeviceProfile>,
        firmware: impl Fn() -> io::Result<FirmwareObservations> + Send + Sync + 'static,
    ) -> io::Result<()> {
        let identity = self.identity;
        let reads = Arc::new(MachineReads {
            profile,
            firmware: Arc::new(firmware),
            mutate: self.mutate,
            firmware_slot: self.firmware_slot,
        });
        self.listener
            .serve(8, move |pipe| handle(pipe, identity.clone(), reads.clone()))
            .await
    }
}

struct MachineReads {
    profile: fn() -> io::Result<DeviceProfile>,
    firmware: FirmwareRead,
    mutate: Option<Mutation>,
    firmware_slot: Arc<Mutex<()>>,
}

impl MachineReads {
    async fn firmware(&self, supplied: &str, identity: &BuildIdentity) -> FirmwareResult {
        if supplied.split_once(' ') != Some((&identity.version, &identity.build)) {
            return FirmwareResult::Incompatible;
        }
        let Ok(slot) = self.firmware_slot.clone().try_lock_owned() else {
            return FirmwareResult::Busy;
        };
        let read = self.firmware.clone();
        let job = tokio::task::spawn_blocking(move || {
            // A client deadline or disconnect cannot release the read slot while WMI is running.
            let _slot = slot;
            read()
        });
        match timeout(REFRESH_DEADLINE, job).await {
            Ok(Ok(Ok(value))) => FirmwareResult::Ready(value.into()),
            Ok(Ok(Err(error))) if error.kind() == io::ErrorKind::WouldBlock => FirmwareResult::Busy,
            Ok(_) => FirmwareResult::Failed,
            Err(_) => FirmwareResult::TimedOut,
        }
    }

    async fn apply(
        &self,
        frame: &str,
        identity: &BuildIdentity,
        pipe: &NamedPipeServer,
    ) -> Outcome {
        let command =
            match Request::decode(frame, identity).and_then(|request| request.command.try_into()) {
                Ok(Control::Firmware(command)) => command,
                Ok(_) => return Outcome::Invalid,
                Err(outcome) => return outcome,
            };
        let Some(mutate) = self.mutate.clone() else {
            return Outcome::Denied;
        };
        if !active_console(pipe) {
            return Outcome::Denied;
        }
        let Ok(slot) = timeout(START_DEADLINE, self.firmware_slot.clone().lock_owned()).await
        else {
            return Outcome::Busy;
        };
        if !active_console(pipe) {
            return Outcome::Denied;
        }
        let task = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            mutate(command)
        });
        match timeout(REFRESH_DEADLINE, task).await {
            Ok(Ok(outcome)) => outcome,
            _ => Outcome::Unknown,
        }
    }
}

#[allow(unsafe_code)]
fn active_console(pipe: &NamedPipeServer) -> bool {
    // Both session identities come from Windows, independent of any frame fields.
    unsafe {
        let mut client = u32::MAX;
        let console = WTSGetActiveConsoleSessionId();
        console != u32::MAX
            && GetNamedPipeClientSessionId(pipe.as_raw_handle(), &mut client) != 0
            && client == console
    }
}

async fn handle(
    connection: NamedPipeServer,
    identity: Arc<BuildIdentity>,
    reads: Arc<MachineReads>,
) -> io::Result<()> {
    let mut reader = FramedRead::new(connection, FrameCodec(STATUS_FRAME_LIMIT));
    let input = bounded(next_frame(&mut reader)).await?;
    let writer = reader.get_mut();
    let pid = std::process::id();
    match input.as_str() {
        "RMB/1 PING" => {
            let frame = format!("RMB/1 PONG {} {} {pid}\n", identity.version, identity.build);
            bounded(writer.write_all(frame.as_bytes())).await
        }
        "RMB/1 PROFILE" => {
            let observed = tokio::task::spawn_blocking(reads.profile)
                .await
                .map_err(io::Error::other)?
                .ok()
                .map(WireProfile::from);
            bounded(send_json(
                writer,
                json!({
                    "protocol": 1, "version": identity.version, "build": identity.build, "pid": pid,
                    "profile": observed
                }),
            ))
            .await
        }
        request if request.starts_with('{') => {
            let outcome = reads.apply(request, &identity, writer).await;
            bounded(send_json(writer, reply_frame(&identity, outcome))).await
        }
        _ => {
            let supplied = input
                .strip_prefix("RMB/1 FIRMWARE ")
                .ok_or_else(|| invalid("unknown machine diagnostics request"))?;
            let data = reads.firmware(supplied, &identity).await;
            bounded(send_json(
                writer,
                json!({
                    "protocol": 1, "version": identity.version, "build": identity.build, "pid": pid,
                    "data": data
                }),
            ))
            .await
        }
    }
}

#[derive(Deserialize)]
struct ProfileReply {
    #[serde(flatten)]
    peer: ReplyIdentity,
    profile: Option<WireProfile>,
}

#[derive(Deserialize)]
struct ReplyIdentity {
    protocol: u8,
    #[serde(flatten)]
    identity: WireIdentity,
    pid: u32,
}

impl ReplyIdentity {
    fn verify(self, pid: NonZeroU32, expected: &BuildIdentity) -> io::Result<()> {
        if self.pid != pid.get()
            || self.protocol != 1
            || BuildIdentity::from(self.identity) != *expected
        {
            return Err(invalid("incompatible machine diagnostics reply"));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct FirmwareReply {
    #[serde(flatten)]
    peer: ReplyIdentity,
    data: FirmwareResult,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "status", content = "firmware", rename_all = "camelCase")]
enum FirmwareResult {
    Ready(WireFirmware),
    Busy,
    TimedOut,
    Failed,
    Incompatible,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct WireFirmware {
    charge_limit: WireReading<u16>,
    performance: WireReading<u8>,
    microphone_desired_muted: WireReading<bool>,
}

#[derive(Serialize, Deserialize)]
struct WireReading<T> {
    status: u8,
    value: Option<T>,
}

impl<T> WireReading<T> {
    fn from_observation<U: Copy>(state: Observation<U>, project: impl FnOnce(U) -> T) -> Self {
        Self {
            status: firmware_status(&state),
            value: observed(&state).map(project),
        }
    }
}

impl From<FirmwareObservations> for WireFirmware {
    fn from(sample: FirmwareObservations) -> Self {
        Self {
            charge_limit: WireReading::from_observation(sample.charge_limit, |limit| {
                u16::from(limit.percent())
            }),
            performance: WireReading::from_observation(sample.performance, performance_code),
            microphone_desired_muted: WireReading::from_observation(
                sample.microphone_desired_muted,
                |value| value,
            ),
        }
    }
}

impl From<WireFirmware> for FirmwareObservations {
    fn from(wire: WireFirmware) -> Self {
        Self {
            charge_limit: firmware_observation(
                wire.charge_limit.status,
                charge_limit(wire.charge_limit.value),
            ),
            performance: firmware_observation(
                wire.performance.status,
                performance(wire.performance.value),
            ),
            microphone_desired_muted: firmware_observation(
                wire.microphone_desired_muted.status,
                wire.microphone_desired_muted.value,
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use koba_domain::ChargeLimit;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static FIRMWARE_READS: AtomicUsize = AtomicUsize::new(0);

    fn fixture_firmware() -> io::Result<FirmwareObservations> {
        FIRMWARE_READS.fetch_add(1, Ordering::Relaxed);
        Ok(FirmwareObservations {
            charge_limit: Observation::Ready(ChargeLimit::Protection80),
            performance: Observation::Denied,
            microphone_desired_muted: Observation::Ready(false),
        })
    }

    fn observed_profile() -> io::Result<DeviceProfile> {
        Ok(DeviceProfile {
            manufacturer: "Fixture manufacturer".into(),
            board_model: "Fixture board".into(),
            bios_version: "Fixture BIOS".into(),
            ..Default::default()
        })
    }

    #[tokio::test]
    async fn confirms_pipe_pid_and_checks_profile_build_identity() {
        let expected = BuildIdentity {
            version: "1.2.11".into(),
            build: format!("g{}", "b".repeat(40)),
        };
        let pid = NonZeroU32::new(std::process::id()).unwrap();
        let server = MachineServer::bind_development(expected.clone()).unwrap();
        let busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task = tokio::spawn(server.run(observed_profile, {
            let busy = busy.clone();
            move || {
                if busy.load(Ordering::Relaxed) {
                    Err(io::ErrorKind::WouldBlock.into())
                } else {
                    fixture_firmware()
                }
            }
        }));
        let client = MachineClient::Development(pid);
        assert_eq!(
            client.identity().await.unwrap(),
            MachineIdentity {
                build: expected.clone(),
                pid
            }
        );
        assert_eq!(
            client.profile(&expected).await.unwrap(),
            observed_profile().unwrap()
        );
        let wrong_build = BuildIdentity {
            build: format!("g{}", "c".repeat(40)),
            ..expected.clone()
        };
        assert_eq!(
            client.profile(&wrong_build).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(
            client.firmware(&wrong_build).await.unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert_eq!(FIRMWARE_READS.load(Ordering::Relaxed), 0);
        assert_eq!(
            client.firmware(&expected).await.unwrap(),
            FirmwareObservations {
                charge_limit: Observation::Ready(ChargeLimit::Protection80),
                performance: Observation::Denied,
                microphone_desired_muted: Observation::Ready(false),
            }
        );
        assert_eq!(FIRMWARE_READS.load(Ordering::Relaxed), 1);
        busy.store(true, Ordering::Relaxed);
        assert_eq!(
            client.firmware(&expected).await.unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        busy.store(false, Ordering::Relaxed);

        // The resident status feed and its sampler both connect on the same tick.
        let (health, profile, firmware) = tokio::join!(
            client.identity(),
            client.profile(&expected),
            client.firmware(&expected),
        );
        assert_eq!(health.unwrap().pid, pid);
        assert_eq!(profile.unwrap(), observed_profile().unwrap());
        assert_eq!(
            firmware.unwrap().charge_limit,
            Observation::Ready(ChargeLimit::Protection80)
        );

        let live_pipe = connect_when_available(&development_endpoint(pid), open_diagnostics)
            .await
            .unwrap();
        let other_pid = NonZeroU32::new(pid.get().wrapping_add(1)).unwrap_or(NonZeroU32::MIN);
        assert_eq!(
            authenticate_pipe(&live_pipe, other_pid).unwrap_err().kind(),
            io::ErrorKind::PermissionDenied
        );
        drop(live_pipe);

        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
    }
}
