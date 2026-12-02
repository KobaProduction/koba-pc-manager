#pragma once
#include "application/remote_control/service.hpp"
#include <QHash>
#include <QHostAddress>
#include <QObject>
#include <QSslConfiguration>
#include <functional>
#include <memory>

namespace manager::adapters::remote_control {
// The session runtime owns this server and uses its Qt event thread for all calls
// and Service completions. Network clients never select their application origin.
class WebSocketServer final : public QObject {
  public:
    using PairingOpen = std::function<bool()>;
    using RedeemCode = std::function<QByteArray(const QByteArray &)>;
    WebSocketServer(std::shared_ptr<application::remote_control::Service> service, QByteArray token_digest,
                    QString device_id, QString name, QObject *parent = nullptr);
    ~WebSocketServer() override;
    bool listen(const QHostAddress &address, quint16 port, const QSslConfiguration &tls);
    bool listen_loopback_for_test();
    void set_pairing(PairingOpen open, RedeemCode redeem);
    void set_interface_macs(QHash<QHostAddress, QString> macs);
    void set_token_digest(QByteArray digest);
    void close();
    bool is_listening() const;
    quint16 port() const;
    QString error_string() const;
    void publish();

  private:
    struct State;
    std::unique_ptr<State> state_;
};
} // namespace manager::adapters::remote_control
