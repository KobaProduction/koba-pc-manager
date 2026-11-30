#pragma once
#include <cstdint>

namespace manager::application::media {
enum class Command : std::uint8_t { Play, Pause, PlayPause, Next, Previous };
enum class Status : std::uint8_t {
    Accepted,
    NotImplemented,
    Unavailable,
    Denied,
    Failed,
    TimedOut,
    InvalidValue
};
// Accepted means native dispatch accepted the command, not observed playback.
class ControlPort {
  public:
    virtual ~ControlPort() = default;
    virtual Status execute(Command command) const = 0;
};
} // namespace manager::application::media
