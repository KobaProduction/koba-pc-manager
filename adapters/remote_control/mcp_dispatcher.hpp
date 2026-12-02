#pragma once
#include "application/remote_control/service.hpp"
#include <QByteArrayView>
#include <QJsonObject>
#include <QObject>
#include <QTimer>
#include <functional>
#include <memory>
#include <optional>

namespace manager::adapters::remote_control {
// JSON-RPC methods for an authenticated, stateless MCP transport.
// Calls and service completions belong to the owning event thread.
class McpDispatcher final : public QObject {
  public:
    using Reply = std::function<void(std::optional<QJsonObject>)>;
    static constexpr auto maximum_frame_bytes = 64 * 1024;
    static constexpr auto protocol_version = "2025-11-25";
    explicit McpDispatcher(std::shared_ptr<application::remote_control::Service> service,
                           QObject *parent = nullptr);
    // The transport validates HTTP headers and grants access before calling handle.
    // An empty reply represents a JSON-RPC notification and carries no response body.
    void handle(QByteArrayView frame, Reply reply,
                const application::remote_control::Caller &caller = application::remote_control::Origin::Mcp);

  private:
    using Caller = application::remote_control::Caller;
    void dispatch(const QJsonObject &request, Reply reply, const Caller &caller);
    void invoke(const QJsonValue &id, const QJsonObject &parameters, Reply reply, const Caller &caller);
    void invoke_command(const QJsonValue &id, QStringView action, QJsonObject arguments, Reply reply,
                        const Caller &caller);
    void submit(QJsonValue id, std::string operation, application::remote_control::Command command,
                Reply reply, const Caller &caller);
    std::shared_ptr<application::remote_control::Service> service_;
    QTimer expiry_;
};
} // namespace manager::adapters::remote_control
