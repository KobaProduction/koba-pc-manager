#pragma once
#include "application/remote_control/network_status.hpp"
#include <QSslConfiguration>

namespace manager::adapters::remote_control {
// The resident preference authority is the only process that calls this, on a worker.
QSslConfiguration load_or_create_identity(const QString &directory);

struct McpLanIdentity {
    QSslConfiguration tls;
    QByteArray authority_pem;
};
McpLanIdentity make_mcp_lan_identity(const QString &directory, const std::vector<std::string> &hosts);
} // namespace manager::adapters::remote_control
