#pragma once
#include <chrono>
#include <cstdint>
#include <functional>
#include <optional>
#include <string>
#include <variant>
#include <vector>

namespace manager::application::remote_control {
using TimePoint = std::chrono::steady_clock::time_point;
enum class Origin : std::uint8_t { Mcp, HomeAssistant };
enum class Status : std::uint8_t {
    Accepted,
    Confirmed,
    Denied,
    Unsupported,
    Unavailable,
    Incompatible,
    TimedOut,
    UnknownOutcome,
    Busy,
    InvalidRequest
};
enum class FirmwareProfile : std::uint8_t { Quiet, Balanced, Performance };
enum class MediaAction : std::uint8_t { Play, Pause, Next, Previous };
enum class Playback : std::uint8_t { Playing, Paused, Stopped };
struct SetBrightness {
    int percent{};
};
struct SetVolume {
    int percent{};
};
struct SetMute {
    bool muted{};
};
struct Media {
    MediaAction action{};
};
struct LockSession {};
struct Shutdown {};
struct SetFirmwareProfile {
    FirmwareProfile profile{};
};
struct SetPowerScheme {
    std::string id;
};
using Command = std::variant<SetBrightness, SetVolume, SetMute, Media, LockSession, Shutdown,
                             SetFirmwareProfile, SetPowerScheme>;
struct Result {
    Status status{Status::Unavailable};
    std::string operation_id;
    std::string detail;
};
using Completion = std::function<void(Result)>;
using DispatchGuard = std::function<bool()>;
struct Access {
    bool enabled{};
    bool read{};
    bool control{};
    bool allow_lock{};
    bool allow_shutdown{};
};
struct Policy {
    Access mcp;
    Access home_assistant;
};
enum class TelemetryField : std::uint8_t {
    CpuPercent,
    MemoryUsedBytes,
    MemoryTotalBytes,
    BatteryPercent,
    BatteryPowerWatts,
    AcOnline,
    BatteryCharging
};
struct Capabilities {
    Status status{Status::Unavailable};
    bool brightness{};
    bool volume{};
    bool mute{};
    bool media_play{};
    bool media_pause{};
    bool media_next{};
    bool media_previous{};
    bool lock{};
    bool shutdown{};
    bool firmware_profile{};
    bool power_scheme{};
    std::vector<std::string> power_schemes;
    std::vector<TelemetryField> telemetry;
};
enum class ObservationStatus : std::uint8_t { Known, Unavailable, Unsupported, Failed };
template <class T> struct Observation {
    std::optional<T> value;
    ObservationStatus status{ObservationStatus::Unavailable};
    std::int64_t observed_at_ms{};
};
struct Snapshot {
    Status status{Status::Unavailable};
    Observation<int> brightness;
    Observation<int> volume;
    Observation<bool> muted;
    Observation<Playback> playback;
    Observation<FirmwareProfile> firmware_profile;
    Observation<std::string> power_scheme;
    Observation<double> cpu_percent;
    Observation<std::uint64_t> memory_used_bytes;
    Observation<std::uint64_t> memory_total_bytes;
    Observation<double> battery_percent;
    // Positive means discharge, negative means charge; never substitute a missing reading with zero.
    Observation<double> battery_power_watts;
    Observation<bool> ac_online;
    Observation<bool> battery_charging;
};
struct ReadResult {
    Status status{Status::Unavailable};
    Capabilities capabilities;
    Snapshot snapshot;
};
// Integration boundary for remote requests, not an owner of native hardware or policy.
class GatewayPort {
  public:
    virtual ~GatewayPort() = default;
    // Cache-only reads: these methods must never perform synchronous native queries.
    virtual Capabilities capabilities() const = 0;
    virtual Snapshot snapshot() const = 0;
    // Nonblocking. True promises exactly one terminal callback after actual execution finishes.
    // Accepted means submitted only; only authoritative observation can produce Confirmed.
    // Invoke the guard once immediately before native work. A denied guard completes without dispatch.
    virtual bool execute(Command command, TimePoint deadline, Completion complete, DispatchGuard guard) = 0;
};
} // namespace manager::application::remote_control
