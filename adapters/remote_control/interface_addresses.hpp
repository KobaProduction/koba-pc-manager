#pragma once
#include "application/remote_control/network_status.hpp"
#include <QNetworkInterface>

namespace manager::adapters::remote_control {
struct DiscoveryLink {
    QNetworkInterface interface;
    QHostAddress address;
    int prefix{};
    bool operator==(const DiscoveryLink &other) const {
        return interface.index() == other.interface.index() && address == other.address &&
               prefix == other.prefix;
    }
};

struct InterfaceInventory {
    std::vector<application::remote_control::InterfaceAddress> addresses;
    std::vector<DiscoveryLink> discovery_links;
};

InterfaceInventory read_interface_inventory();
} // namespace manager::adapters::remote_control
