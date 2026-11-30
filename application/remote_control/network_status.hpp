#pragma once
#include <string>
#include <vector>

namespace manager::application::remote_control {
struct InterfaceAddress {
    std::string name;
    std::string ipv4;
    bool serves_mcp{};
    bool operator==(const InterfaceAddress &) const = default;
};

struct NetworkStatus {
    std::vector<InterfaceAddress> addresses{};
    int home_assistant_port{};
    int mcp_port{};
    std::string mcp_authority_pem{};
    bool operator==(const NetworkStatus &) const = default;
};
} // namespace manager::application::remote_control
