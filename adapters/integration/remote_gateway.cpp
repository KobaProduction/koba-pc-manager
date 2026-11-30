#include "adapters/integration/remote_gateway.hpp"
#include <QCoreApplication>
#include <QPointer>
#include <QThread>
#include <cmath>
#include <mutex>
#include <tuple>

namespace manager::adapters {
namespace remote = application::remote_control;
namespace {
std::int64_t now_ms() {
    return std::chrono::duration_cast<std::chrono::milliseconds>(
               std::chrono::system_clock::now().time_since_epoch())
        .count();
}
template <typename T>
remote::Observation<T> observed(const std::optional<T> &value, remote::ObservationStatus status) {
    return {value, value ? remote::ObservationStatus::Known : status, now_ms()};
}
template <typename T> auto payload(const remote::Observation<T> &value) {
    return std::pair(value.value, value.status);
}
auto payload(const remote::Snapshot &value) {
    return std::tuple(value.status, payload(value.brightness), payload(value.volume), payload(value.muted),
                      payload(value.playback), payload(value.firmware_profile), payload(value.power_scheme),
                      payload(value.cpu_percent), payload(value.memory_used_bytes),
                      payload(value.memory_total_bytes), payload(value.battery_percent),
                      payload(value.battery_power_watts), payload(value.ac_online),
                      payload(value.battery_charging));
}
auto payload(const remote::Capabilities &value) {
    return std::tuple(value.status, value.brightness, value.volume, value.mute, value.media_play,
                      value.media_pause, value.media_next, value.media_previous, value.lock, value.shutdown,
                      value.firmware_profile, value.power_scheme, value.power_schemes, value.telemetry);
}
remote::Status brightness_status(application::display::BrightnessStatus status) {
    using Native = application::display::BrightnessStatus;
    switch (status) {
    case Native::Ready:
        return remote::Status::Confirmed;
    case Native::NotImplemented:
        return remote::Status::Unsupported;
    case Native::Denied:
        return remote::Status::Denied;
    case Native::Unconfirmed:
        return remote::Status::UnknownOutcome;
    default:
        return remote::Status::Unavailable;
    }
}
remote::Status audio_status(application::audio::Status status) {
    using Native = application::audio::Status;
    switch (status) {
    case Native::Ready:
        return remote::Status::Confirmed;
    case Native::NotImplemented:
        return remote::Status::Unsupported;
    case Native::Denied:
        return remote::Status::Denied;
    case Native::InvalidValue:
        return remote::Status::InvalidRequest;
    case Native::Unconfirmed:
        return remote::Status::UnknownOutcome;
    default:
        return remote::Status::Unavailable;
    }
}
remote::Status profile_status(application::performance::Status status) {
    using Native = application::performance::Status;
    switch (status) {
    case Native::Confirmed:
        return remote::Status::Confirmed;
    case Native::PermissionDenied:
        return remote::Status::Denied;
    case Native::NotImplemented:
    case Native::UnsupportedHardware:
    case Native::UnverifiedFirmware:
        return remote::Status::Unsupported;
    case Native::OutcomeUnknown:
    case Native::AppliedUnconfirmed:
        return remote::Status::UnknownOutcome;
    default:
        return remote::Status::Unavailable;
    }
}
remote::Status scheme_status(application::power::Status status) {
    using Native = application::power::Status;
    switch (status) {
    case Native::Ready:
        return remote::Status::Confirmed;
    case Native::NotImplemented:
        return remote::Status::Unsupported;
    case Native::Denied:
        return remote::Status::Denied;
    case Native::Unconfirmed:
        return remote::Status::UnknownOutcome;
    default:
        return remote::Status::Unavailable;
    }
}
remote::ObservationStatus observation_status(remote::Status status) {
    if (status == remote::Status::Unsupported)
        return remote::ObservationStatus::Unsupported;
    return status == remote::Status::Unavailable ? remote::ObservationStatus::Unavailable
                                                 : remote::ObservationStatus::Failed;
}
void brightness(remote::Snapshot &snapshot, const application::display::Brightness &reading) {
    std::optional<int> percent;
    if (reading.status == application::display::BrightnessStatus::Ready && reading.percent &&
        *reading.percent <= 100)
        percent = static_cast<int>(*reading.percent);
    snapshot.brightness = observed(percent, observation_status(brightness_status(reading.status)));
}
void volume(remote::Snapshot &snapshot, const application::audio::Observation &reading) {
    std::optional<int> percent;
    if (reading.status == application::audio::Status::Ready && reading.percent && *reading.percent <= 100)
        percent = static_cast<int>(*reading.percent);
    const auto status = observation_status(audio_status(reading.status));
    snapshot.volume = observed(percent, status);
    snapshot.muted = observed(
        reading.status == application::audio::Status::Ready ? reading.muted : std::optional<bool>{}, status);
}
std::optional<remote::FirmwareProfile> profile(application::performance::Profile native) {
    using Native = application::performance::Profile;
    switch (native) {
    case Native::Quiet:
        return remote::FirmwareProfile::Quiet;
    case Native::Balanced:
        return remote::FirmwareProfile::Balanced;
    case Native::Turbo:
        return remote::FirmwareProfile::Performance;
    default:
        return {};
    }
}
application::performance::Profile profile(remote::FirmwareProfile value) {
    using Native = application::performance::Profile;
    switch (value) {
    case remote::FirmwareProfile::Quiet:
        return Native::Quiet;
    case remote::FirmwareProfile::Balanced:
        return Native::Balanced;
    case remote::FirmwareProfile::Performance:
        return Native::Turbo;
    }
    return Native::FullSpeed;
}
void firmware(remote::Snapshot &snapshot, const application::performance::Observation &reading) {
    const auto native_status = reading.status;
    const bool known = native_status == application::performance::Status::Available ||
                       native_status == application::performance::Status::Confirmed;
    snapshot.firmware_profile = observed(known && reading.profile ? profile(*reading.profile)
                                                                  : std::optional<remote::FirmwareProfile>{},
                                         observation_status(profile_status(native_status)));
}
void schemes(remote::Snapshot &snapshot, const application::power::Snapshot &reading) {
    std::optional<std::string> active;
    if (reading.status == application::power::Status::Ready && !reading.active.empty())
        active = reading.active;
    snapshot.power_scheme = observed(active, observation_status(scheme_status(reading.status)));
}
void system_telemetry(remote::Snapshot &snapshot, const application::telemetry::Snapshot &reading) {
    const auto status = reading.status == application::telemetry::Status::NotImplemented
                            ? remote::ObservationStatus::Unsupported
                            : remote::ObservationStatus::Unavailable;
    const bool known = reading.status == application::telemetry::Status::Ready;
    snapshot.cpu_percent = observed(known && reading.cpu_percent && std::isfinite(*reading.cpu_percent) &&
                                            *reading.cpu_percent >= 0 && *reading.cpu_percent <= 100
                                        ? reading.cpu_percent
                                        : std::optional<double>{},
                                    status);
    snapshot.memory_total_bytes =
        observed(known ? reading.memory_total_bytes : std::optional<std::uint64_t>{}, status);
    std::optional<std::uint64_t> used;
    if (known && reading.memory_total_bytes && reading.memory_available_bytes &&
        *reading.memory_available_bytes <= *reading.memory_total_bytes)
        used = *reading.memory_total_bytes - *reading.memory_available_bytes;
    snapshot.memory_used_bytes = observed(used, status);
}
void battery_telemetry(remote::Snapshot &snapshot, const application::battery::Telemetry &reading) {
    const bool known = reading.status == application::battery::TelemetryStatus::Available;
    const auto status = reading.status == application::battery::TelemetryStatus::NotImplemented
                            ? remote::ObservationStatus::Unsupported
                            : remote::ObservationStatus::Unavailable;
    std::optional<double> percent;
    if (known && reading.percent && *reading.percent >= 0 && *reading.percent <= 100)
        percent = *reading.percent;
    snapshot.battery_percent = observed(percent, status);
    snapshot.ac_online = observed(known ? reading.online : std::optional<bool>{}, status);
    snapshot.battery_charging = observed(known ? reading.charging : std::optional<bool>{}, status);
    std::optional<double> watts;
    if (known && reading.rate_w && std::isfinite(*reading.rate_w))
        watts = -*reading.rate_w; // Native battery Rate is positive while charging.
    snapshot.battery_power_watts = observed(watts, status);
}
void append_telemetry(remote::Capabilities &caps, const remote::Snapshot &snapshot) {
    using Field = remote::TelemetryField;
    if (snapshot.memory_total_bytes.value)
        caps.telemetry.insert(caps.telemetry.end(),
                              {Field::CpuPercent, Field::MemoryTotalBytes, Field::MemoryUsedBytes});
    if (snapshot.battery_percent.value || snapshot.ac_online.value || snapshot.battery_charging.value)
        caps.telemetry.insert(caps.telemetry.end(), {Field::BatteryPercent, Field::BatteryPowerWatts,
                                                     Field::AcOnline, Field::BatteryCharging});
}
remote::Snapshot read_state(const RemoteDependencies &ports) {
    remote::Snapshot snapshot;
    if (ports.brightness)
        brightness(snapshot, ports.brightness->read());
    if (ports.volume)
        volume(snapshot, ports.volume->read());
    if (ports.performance)
        firmware(snapshot, ports.performance->read());
    if (ports.system)
        system_telemetry(snapshot, ports.system->read());
    if (ports.battery)
        battery_telemetry(snapshot, ports.battery->read());
    snapshot.status = remote::Status::Confirmed;
    return snapshot;
}
void command_capabilities(remote::Capabilities &caps, const RemoteDependencies &ports,
                          const remote::Snapshot &snapshot) {
    caps.brightness = snapshot.brightness.value.has_value();
    caps.volume = snapshot.volume.value.has_value();
    caps.mute = snapshot.muted.value.has_value();
    caps.firmware_profile = snapshot.firmware_profile.value.has_value();
    caps.power_scheme = !caps.power_schemes.empty();
    caps.media_play = caps.media_pause = caps.media_next = caps.media_previous =
        ports.media_commands && ports.media;
    caps.lock = caps.shutdown = ports.session_commands && ports.session;
    append_telemetry(caps, snapshot);
    caps.status = remote::Status::Confirmed;
}
std::pair<remote::Capabilities, remote::Snapshot> read_all(const RemoteDependencies &ports) {
    remote::Capabilities caps;
    auto snapshot = read_state(ports);
    if (ports.schemes) {
        const auto reading = ports.schemes->read();
        schemes(snapshot, reading);
        if (reading.status == application::power::Status::Ready)
            for (const auto &scheme : reading.schemes)
                caps.power_schemes.push_back(scheme.id);
    }
    command_capabilities(caps, ports, snapshot);
    return {std::move(caps), std::move(snapshot)};
}
std::optional<application::media::Command> media_command(remote::MediaAction action) {
    using Native = application::media::Command;
    switch (action) {
    case remote::MediaAction::Play:
        return Native::Play;
    case remote::MediaAction::Pause:
        return Native::Pause;
    case remote::MediaAction::Next:
        return Native::Next;
    case remote::MediaAction::Previous:
        return Native::Previous;
    }
    return {};
}
struct Execute {
    const RemoteDependencies &ports;
    remote::Snapshot &snapshot;
    remote::Status operator()(const remote::SetBrightness &command) const {
        if (!ports.brightness || command.percent < 0 || command.percent > 100)
            return remote::Status::InvalidRequest;
        const auto result = ports.brightness->set(static_cast<unsigned int>(command.percent));
        brightness(snapshot, result);
        return result.status == application::display::BrightnessStatus::Ready &&
                       result.percent != static_cast<unsigned int>(command.percent)
                   ? remote::Status::UnknownOutcome
                   : brightness_status(result.status);
    }
    remote::Status operator()(const remote::SetVolume &command) const {
        if (!ports.volume || command.percent < 0 || command.percent > 100)
            return remote::Status::InvalidRequest;
        const auto result = ports.volume->set_percent(static_cast<unsigned int>(command.percent));
        volume(snapshot, result);
        return result.status == application::audio::Status::Ready &&
                       result.percent != static_cast<unsigned int>(command.percent)
                   ? remote::Status::UnknownOutcome
                   : audio_status(result.status);
    }
    remote::Status operator()(const remote::SetMute &command) const {
        if (!ports.volume)
            return remote::Status::Unsupported;
        const auto result = ports.volume->set_muted(command.muted);
        volume(snapshot, result);
        return result.status == application::audio::Status::Ready && result.muted != command.muted
                   ? remote::Status::UnknownOutcome
                   : audio_status(result.status);
    }
    remote::Status operator()(const remote::SetFirmwareProfile &command) const {
        if (!ports.performance)
            return remote::Status::Unsupported;
        const auto native_profile = profile(command.profile);
        if (native_profile == application::performance::Profile::FullSpeed)
            return remote::Status::InvalidRequest;
        const auto result = ports.performance->request(native_profile);
        firmware(snapshot, result);
        return profile_status(result.status);
    }
    remote::Status operator()(const remote::SetPowerScheme &command) const {
        if (!ports.schemes)
            return remote::Status::Unsupported;
        const auto status = ports.schemes->select(command.id);
        const auto reading = ports.schemes->read();
        schemes(snapshot, reading);
        if (status == application::power::Status::Ready &&
            (reading.status != application::power::Status::Ready || reading.active != command.id))
            return remote::Status::UnknownOutcome;
        return scheme_status(status);
    }
    remote::Status operator()(const remote::Media &command) const {
        if (!ports.media || !ports.media_commands)
            return remote::Status::Unsupported;
        const auto native = media_command(command.action);
        if (!native)
            return remote::Status::InvalidRequest;
        const auto status = ports.media->execute(*native);
        if (status == application::media::Status::Accepted)
            return remote::Status::Accepted;
        if (status == application::media::Status::Denied)
            return remote::Status::Denied;
        return status == application::media::Status::TimedOut ? remote::Status::UnknownOutcome
                                                              : remote::Status::Unavailable;
    }
    remote::Status session_status(application::system::Status status) const {
        if (status == application::system::Status::Accepted)
            return remote::Status::Accepted;
        return status == application::system::Status::Denied ? remote::Status::Denied
                                                             : remote::Status::Unavailable;
    }
    remote::Status operator()(const remote::LockSession &) const {
        return ports.session && ports.session_commands ? session_status(ports.session->lock())
                                                       : remote::Status::Unsupported;
    }
    remote::Status operator()(const remote::Shutdown &) const {
        return ports.session && ports.session_commands ? session_status(ports.session->shutdown())
                                                       : remote::Status::Unsupported;
    }
};
remote::Status execute_native(const RemoteDependencies &ports, remote::Snapshot &snapshot,
                              const remote::Command &command, remote::TimePoint deadline,
                              const remote::DispatchGuard &guard) {
    if (std::chrono::steady_clock::now() >= deadline)
        return remote::Status::TimedOut;
    try {
        const auto ready = ports.write_readiness ? ports.write_readiness() : remote::Status::Confirmed;
        if (ready != remote::Status::Confirmed)
            return ready;
        return guard() ? std::visit(Execute{ports, snapshot}, command) : remote::Status::Denied;
    } catch (...) {
        return remote::Status::UnknownOutcome;
    }
}
} // namespace
struct RemoteGateway::State {
    explicit State(RemoteDependencies value) : ports(std::move(value)) {}
    RemoteDependencies ports;
    mutable std::mutex mutex;
    remote::Capabilities capabilities;
    remote::Snapshot snapshot;
    bool busy{}, refresh_pending{};
};
struct RemoteGateway::Work {
    remote::Capabilities capabilities;
    remote::Snapshot snapshot;
    remote::Result result;
    remote::Completion completion;
    bool refreshed{};
};
RemoteGateway::RemoteGateway(RemoteDependencies dependencies, QThreadPool &workers, QObject *parent)
    : QObject(parent), state_(std::make_shared<State>(std::move(dependencies))), workers_(workers) {}
RemoteGateway::~RemoteGateway() = default;
remote::Capabilities RemoteGateway::capabilities() const {
    const std::lock_guard lock(state_->mutex);
    return state_->capabilities;
}
remote::Snapshot RemoteGateway::snapshot() const {
    const std::lock_guard lock(state_->mutex);
    return state_->snapshot;
}
bool RemoteGateway::publish(Work &result) {
    const std::lock_guard lock(state_->mutex);
    const bool changed_value =
        payload(state_->snapshot) != payload(result.snapshot) ||
        (result.refreshed && payload(state_->capabilities) != payload(result.capabilities));
    state_->snapshot = std::move(result.snapshot);
    if (result.refreshed)
        state_->capabilities = std::move(result.capabilities);
    state_->busy = false;
    return changed_value;
}
void RemoteGateway::finished(Work result) {
    const QPointer<RemoteGateway> owner(this);
    const auto state = state_;
    if (publish(result))
        emit changed();
    if (result.completion)
        result.completion(std::move(result.result));
    bool pending{};
    {
        const std::lock_guard lock(state->mutex);
        pending = std::exchange(state->refresh_pending, false);
    }
    if (pending && owner)
        owner->refresh();
}
void RemoteGateway::start(std::function<Work()> task) {
    const QPointer<RemoteGateway> owner(this);
    // The application outlives the worker pool and can deliver a result after the gateway closes.
    auto *application = QCoreApplication::instance();
    workers_.start([application, owner, task = std::move(task)] {
        auto complete = [owner, result = task()]() mutable {
            if (owner)
                owner->finished(std::move(result));
            else if (result.completion)
                result.completion(std::move(result.result));
        };
        if (!QMetaObject::invokeMethod(application, std::move(complete), Qt::QueuedConnection))
            qWarning("Could not deliver remote operation completion");
    });
}
bool RemoteGateway::execute(remote::Command command, remote::TimePoint deadline, remote::Completion complete,
                            remote::DispatchGuard guard) {
    if (QThread::currentThread() != thread() || !complete || !guard)
        return false;
    const std::lock_guard lock(state_->mutex);
    if (state_->busy)
        return false;
    state_->busy = true;
    const auto state = state_;
    const auto snapshot_value = state_->snapshot;
    start([state, command, deadline, snapshot_value, complete = std::move(complete),
           guard = std::move(guard)]() mutable {
        Work result{{}, snapshot_value, {}, std::move(complete), false};
        result.result.status = execute_native(state->ports, result.snapshot, command, deadline, guard);
        return result;
    });
    return true;
}
void RemoteGateway::refresh() {
    if (QThread::currentThread() != thread())
        return;
    const std::lock_guard lock(state_->mutex);
    if (state_->busy) {
        state_->refresh_pending = true;
        return;
    }
    state_->busy = true;
    const auto state = state_;
    start([state] {
        Work result;
        result.refreshed = true;
        try {
            auto [caps, snapshot_value] = read_all(state->ports);
            result.capabilities = std::move(caps);
            result.snapshot = std::move(snapshot_value);
        } catch (...) {
            result.capabilities.status = result.snapshot.status = remote::Status::Unavailable;
        }
        return result;
    });
}
} // namespace manager::adapters
