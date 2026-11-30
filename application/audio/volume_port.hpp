#pragma once
#include <cstdint>
#include <optional>

namespace manager::application::audio {
enum class Status : std::uint8_t {
    Ready,
    NotImplemented,
    Unavailable,
    Denied,
    Failed,
    InvalidValue,
    Unconfirmed
};
struct Observation {
    Status status{Status::Unavailable};
    std::optional<unsigned int> percent;
    std::optional<bool> muted;
};
// Synchronous native work belongs on the resident session's bounded worker.
class VolumePort {
  public:
    virtual ~VolumePort() = default;
    virtual Observation read() const = 0;
    virtual Observation set_percent(unsigned int percent) const = 0;
    virtual Observation set_muted(bool muted) const = 0;
};
} // namespace manager::application::audio
