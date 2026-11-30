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
} // namespace

std::vector<InterfaceAddress> read_interface_addresses() {
    std::vector<InterfaceAddress> addresses;
    std::set<std::string> seen;
    for (const auto &interface : QNetworkInterface::allInterfaces()) {
        if (active(interface))
            append_addresses(interface, addresses, seen);
    }
    std::ranges::sort(addresses, [](const InterfaceAddress &left, const InterfaceAddress &right) {
        return std::tie(left.name, left.ipv4) < std::tie(right.name, right.ipv4);
    });
    return addresses;
}
} // namespace manager::adapters::remote_control
