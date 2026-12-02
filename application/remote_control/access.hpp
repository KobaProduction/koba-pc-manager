#pragma once
#include <cstdint>
#include <optional>
#include <string>
#include <utility>
#include <vector>

namespace manager::application::remote_control {
enum class Origin : std::uint8_t { Mcp, HomeAssistant };
enum class Grant : std::uint8_t {
    Read,
    Brightness,
    Volume,
    Media,
    FirmwareProfile,
    PowerScheme,
    Lock,
    Shutdown
};

constexpr int device_permission(Grant grant) {
    if (grant < Grant::Brightness || grant > Grant::PowerScheme)
        return 0;
    return 1 << (static_cast<int>(grant) - static_cast<int>(Grant::Brightness));
}
inline constexpr int all_device_permissions = (device_permission(Grant::PowerScheme) << 1) - 1;

struct Access {
    bool enabled{};
    bool read{};
    bool control{};
    bool allow_lock{};
    bool allow_shutdown{};
    std::optional<int> device_permissions{};

    int effective_device_permissions() const {
        return device_permissions.value_or(control ? all_device_permissions : 0);
    }
    bool allows(Grant grant) const {
        if (!enabled)
            return false;
        switch (grant) {
        case Grant::Read:
            return read;
        case Grant::Lock:
            return allow_lock;
        case Grant::Shutdown:
            return allow_shutdown;
        default:
            return (effective_device_permissions() & device_permission(grant)) != 0;
        }
    }
    bool operator==(const Access &) const = default;
};

struct McpToken {
    std::string id;
    std::string name;
    std::string digest;
    Access access{.enabled = true, .read = true};
    bool operator==(const McpToken &) const = default;
};

struct Caller {
    Origin origin;
    std::string digest;

    // Home Assistant and local MCP use their transport's access policy.
    Caller(Origin source, std::string verifier = {}) : origin(source), digest(std::move(verifier)) {}
};

struct Policy {
    Access mcp;
    Access home_assistant;
    std::vector<McpToken> mcp_tokens{};
};
} // namespace manager::application::remote_control
