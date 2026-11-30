#pragma once
#include <cstdint>
#include <optional>

namespace manager::application::telemetry {
enum class Status : std::uint8_t { Ready, NotImplemented, Unavailable, Failed };
struct Snapshot {
    Status status{Status::Unavailable};
    // CPU is an interval measurement; the first sample has no percentage.
    std::optional<double> cpu_percent;
    std::optional<std::uint64_t> memory_total_bytes;
    std::optional<std::uint64_t> memory_available_bytes;
};
class SystemPort {
  public:
    virtual ~SystemPort() = default;
    virtual Snapshot read() = 0;
};
} // namespace manager::application::telemetry
