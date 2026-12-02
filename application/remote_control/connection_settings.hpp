#pragma once
#include "application/remote_control/access.hpp"
#include <algorithm>
#include <string>
#include <string_view>

namespace manager::application::remote_control {
inline constexpr int home_assistant_port = 9171;
inline constexpr int mcp_port = 9172;
inline constexpr std::size_t maximum_mcp_tokens = 32;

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
    bool anonymous{};
    std::vector<McpToken> tokens{};
    std::optional<int> device_permissions{};
    bool operator==(const ConnectionSettings &) const = default;
};

using HomeAssistantSettings = ConnectionSettings;

inline HomeAssistantSettings default_home_assistant_settings() {
    return {.control = true, .allow_lock = true};
}

inline Access default_mcp_token_access() {
    const auto settings = default_home_assistant_settings();
    return {.enabled = true,
            .read = settings.read,
            .allow_lock = settings.allow_lock,
            .allow_shutdown = settings.allow_shutdown,
            .device_permissions =
                settings.device_permissions.value_or(settings.control ? all_device_permissions : 0)};
}

inline bool is_lower_hex(std::string_view value, std::size_t size) {
    return value.size() == size && std::ranges::all_of(value, [](char ch) {
               return (ch >= '0' && ch <= '9') || (ch >= 'a' && ch <= 'f');
           });
}
inline bool valid_connection_fields(const ConnectionSettings &settings) {
    const auto path = [](const std::string &value) {
        return value.size() <= 1024 &&
               std::none_of(value.begin(), value.end(), [](unsigned char ch) { return ch < 32; });
    };
    return settings.port >= 1024 && settings.port <= 65535 && path(settings.certificate) &&
           path(settings.private_key);
}
inline bool valid_device_permissions(const std::optional<int> &permissions) {
    return !permissions || (*permissions >= 0 && *permissions <= all_device_permissions);
}
inline bool valid(const ConnectionSettings &settings) {
    const bool digest = is_lower_hex(settings.token_digest, 64);
    return valid_connection_fields(settings) && valid_device_permissions(settings.device_permissions) &&
           !settings.lan && !settings.anonymous && settings.tokens.empty() &&
           (settings.token_digest.empty() || digest) && (!settings.enabled || (digest && settings.read));
}
inline bool valid_mcp_token(const McpToken &token) {
    return (token.id == "legacy" || is_lower_hex(token.id, 32)) && !token.name.empty() &&
           token.name.size() <= 256 &&
           std::ranges::none_of(token.name, [](unsigned char ch) { return ch < 32 || ch == 127; }) &&
           is_lower_hex(token.digest, 64) && token.access.enabled &&
           valid_device_permissions(token.access.device_permissions);
}
inline bool valid_mcp(const ConnectionSettings &settings) {
    if (!valid_connection_fields(settings) || (settings.anonymous && settings.lan) ||
        !settings.token_digest.empty() || settings.device_permissions ||
        settings.tokens.size() > maximum_mcp_tokens)
        return false;
    for (auto current = settings.tokens.begin(); current != settings.tokens.end(); ++current) {
        if (!valid_mcp_token(*current) ||
            std::any_of(settings.tokens.begin(), current, [&](const auto &other) {
                return other.id == current->id || other.digest == current->digest;
            }))
            return false;
    }
    return true;
}
inline bool valid_connections(const ConnectionSettings &home_assistant, const ConnectionSettings &mcp) {
    return valid(home_assistant) && valid_mcp(mcp) &&
           (!home_assistant.enabled || !mcp.enabled || home_assistant.port != mcp.port);
}
} // namespace manager::application::remote_control
