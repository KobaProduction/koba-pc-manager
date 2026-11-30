#pragma once
#include "application/remote_control/network_status.hpp"
#include <QJsonArray>
#include <QJsonObject>

namespace manager::adapters {
inline QJsonObject encode_remote_network(const application::remote_control::NetworkStatus &network) {
    QJsonArray addresses;
    for (const auto &address : network.addresses)
        addresses.append(QJsonObject{{"name", QString::fromStdString(address.name)},
                                     {"ipv4", QString::fromStdString(address.ipv4)},
                                     {"mcp", address.serves_mcp}});
    return {{"addresses", addresses},
            {"homeAssistantPort", network.home_assistant_port},
            {"mcpPort", network.mcp_port},
            {"mcpAuthority", QString::fromStdString(network.mcp_authority_pem)}};
}

inline application::remote_control::NetworkStatus decode_remote_network(const QJsonObject &object) {
    using application::remote_control::NetworkStatus;
    const auto addresses = object.value("addresses").toArray();
    if (addresses.size() > 32)
        return {};
    NetworkStatus network{.home_assistant_port = object.value("homeAssistantPort").toInt(),
                          .mcp_port = object.value("mcpPort").toInt(),
                          .mcp_authority_pem = object.value("mcpAuthority").toString().toStdString()};
    for (const auto &value : addresses) {
        const auto address = value.toObject();
        network.addresses.push_back({address.value("name").toString().toStdString(),
                                     address.value("ipv4").toString().toStdString(),
                                     address.value("mcp").toBool()});
    }
    return network;
}
} // namespace manager::adapters
