#include "adapters/platform/remote_controls.hpp"
#include <mutex>
#include <windows.h>

namespace manager::adapters {
namespace {
using application::telemetry::Snapshot;
using application::telemetry::Status;
struct CpuTimes {
    std::uint64_t idle{};
    std::uint64_t kernel{};
    std::uint64_t user{};
};
std::uint64_t ticks(const FILETIME &time) {
    return (static_cast<std::uint64_t>(time.dwHighDateTime) << 32) | time.dwLowDateTime;
}
std::optional<CpuTimes> cpu_times() {
    FILETIME idle{}, kernel{}, user{};
    // GetSystemTimes reports only one processor group; do not label it total CPU.
    if (GetActiveProcessorGroupCount() != 1 || !GetSystemTimes(&idle, &kernel, &user))
        return {};
    return CpuTimes{ticks(idle), ticks(kernel), ticks(user)};
}
std::optional<double> utilization(const CpuTimes &before, const CpuTimes &after) {
    if (after.idle < before.idle || after.kernel < before.kernel || after.user < before.user)
        return {};
    const auto elapsed = after.kernel - before.kernel + after.user - before.user;
    const auto idle = after.idle - before.idle;
    if (elapsed == 0 || idle > elapsed)
        return {};
    return 100.0 * static_cast<double>(elapsed - idle) / static_cast<double>(elapsed);
}
void read_memory(Snapshot &result) {
    MEMORYSTATUSEX memory{};
    memory.dwLength = sizeof(memory);
    if (GlobalMemoryStatusEx(&memory) && memory.ullAvailPhys <= memory.ullTotalPhys &&
        memory.ullTotalPhys > 0) {
        result.memory_total_bytes = memory.ullTotalPhys;
        result.memory_available_bytes = memory.ullAvailPhys;
    }
}
class NativeSystemTelemetry final : public application::telemetry::SystemPort {
  public:
    Snapshot read() override {
        const std::lock_guard lock(mutex_);
        Snapshot result;
        read_memory(result);
        const auto current = cpu_times();
        if (previous_ && current)
            result.cpu_percent = utilization(*previous_, *current);
        previous_ = current;
        result.status = result.memory_total_bytes || current ? Status::Ready : Status::Failed;
        return result;
    }

  private:
    std::mutex mutex_;
    std::optional<CpuTimes> previous_;
};
} // namespace
std::shared_ptr<application::telemetry::SystemPort> make_system_telemetry() {
    return std::make_shared<NativeSystemTelemetry>();
}
} // namespace manager::adapters
