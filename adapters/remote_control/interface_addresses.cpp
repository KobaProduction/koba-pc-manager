#include "adapters/remote_control/interface_addresses.hpp"
#include <QNetworkInterface>
#include <algorithm>
#include <set>
#include <tuple>

namespace manager::adapters::remote_control {
namespace {
using application::remote_control::InterfaceAddress;
constexpr std::size_t maximum_addresses = 32;

bool active(const QNetworkInterface &interface) {
    const auto flags = interface.flags();
    return flags.testFlag(QNetworkInterface::IsUp) && flags.testFlag(QNetworkInterface::IsRunning) &&
           !flags.testFlag(QNetworkInterface::IsLoopBack);
}

bool usable(const QHostAddress &address) {
    return address.protocol() == QAbstractSocket::IPv4Protocol && address.toIPv4Address() != 0 &&
           !address.isLoopback() && !address.isMulticast() && address != QHostAddress::Broadcast;
}
bool discovery_eligible(const QNetworkInterface &interface) {
    const auto flags = interface.flags();
    return (interface.type() == QNetworkInterface::Ethernet || interface.type() == QNetworkInterface::Wifi) &&
           flags.testFlag(QNetworkInterface::CanMulticast) &&
           !flags.testFlag(QNetworkInterface::IsPointToPoint);
}

void append_addresses(const QNetworkInterface &interface, std::vector<InterfaceAddress> &addresses,
                      std::set<std::string> &seen) {
    for (const auto &entry : interface.addressEntries()) {
        if (!usable(entry.ip()) || addresses.size() >= maximum_addresses)
            continue;
        auto ip = entry.ip().toString().toStdString();
        if (seen.insert(ip).second)
            addresses.push_back({interface.humanReadableName().left(128).toStdString(), std::move(ip)});
    }
}

void append_discovery_link(const QNetworkInterface &interface, std::vector<DiscoveryLink> &links) {
    if (!discovery_eligible(interface))
        return;
    const auto entries = interface.addressEntries();
    const auto entry = std::ranges::find_if(entries, [](const auto &candidate) {
        return usable(candidate.ip()) && !candidate.ip().isLinkLocal() && candidate.prefixLength() > 0 &&
               candidate.prefixLength() < 32;
    });
    if (entry != entries.end())
        links.push_back({interface, entry->ip(), entry->prefixLength()});
}
} // namespace

InterfaceInventory read_interface_inventory() {
    InterfaceInventory inventory;
    std::set<std::string> seen;
    for (const auto &interface : QNetworkInterface::allInterfaces()) {
        if (!active(interface))
            continue;
        append_addresses(interface, inventory.addresses, seen);
        append_discovery_link(interface, inventory.discovery_links);
    }
    std::ranges::sort(inventory.addresses, [](const InterfaceAddress &left, const InterfaceAddress &right) {
        return std::tie(left.name, left.ipv4) < std::tie(right.name, right.ipv4);
    });
    return inventory;
}
} // namespace manager::adapters::remote_control
