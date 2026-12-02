#pragma once
#include <QObject>
#include <QSslConfiguration>
#include <memory>
#include <string>
#include <vector>

namespace manager::application::remote_control {
class Service;
}

namespace manager::adapters::remote_control {
class McpDispatcher;

// Own this transport and the dispatcher on the session event thread. The
// dispatcher and service outlive the transport. HTTP workers forward asynchronously.
class McpHttpServer final : public QObject {
  public:
    McpHttpServer(McpDispatcher &dispatcher, application::remote_control::Service &service,
                  QObject *parent = nullptr);
    ~McpHttpServer() override;
    bool listen_local(quint16 port, bool anonymous = false);
    bool listen_lan(quint16 port, const QSslConfiguration &tls, const std::vector<std::string> &hosts);
    void close();
    bool is_listening() const;
    quint16 port() const;
    QString error_string() const;

  private:
    struct State;
    std::unique_ptr<State> state_;
};
} // namespace manager::adapters::remote_control
