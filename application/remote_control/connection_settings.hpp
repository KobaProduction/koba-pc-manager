#pragma once
#include <algorithm>
#include <string>

namespace manager::application::remote_control {
inline constexpr int home_assistant_port = 9171;
inline constexpr int mcp_port = 9172;

struct ConnectionSettings {
    bool enabled{};
    bool control{};
    bool allow_lock{};
    bool allow_shutdown{};
    int port{home_assistant_port};
    std::string certificate{};
    std::string private_key{};
    std::string token_digest{};
    bool read{true};
    bool lan{};
    bool operator==(const ConnectionSettings &) const = default;
};

using HomeAssistantSettings = ConnectionSettings;

inline bool valid(const ConnectionSettings &settings) {
    const auto path = [](const std::string &value) {
        return value.size() <= 1024 &&
               std::none_of(value.begin(), value.end(), [](unsigned char ch) { return ch < 32; });
    };
    const bool digest = settings.token_digest.size() == 64 &&
                        std::all_of(settings.token_digest.begin(), settings.token_digest.end(), [](char ch) {
                            return (ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f');
                        });
    return settings.port >= 1024 && settings.port <= 65535 && path(settings.certificate) &&
           path(settings.private_key) && (settings.token_digest.empty() || digest) &&
           (!settings.enabled || digest);
}
inline bool valid_connections(const ConnectionSettings &home_assistant, const ConnectionSettings &mcp) {
    return valid(home_assistant) && valid(mcp) && !home_assistant.lan &&
           (!home_assistant.enabled || home_assistant.read) &&
           (!home_assistant.enabled || !mcp.enabled || home_assistant.port != mcp.port);
}
} // namespace manager::application::remote_control
