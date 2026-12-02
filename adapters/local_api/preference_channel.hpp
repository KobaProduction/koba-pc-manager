#pragma once
#include "adapters/storage/ui_preferences/store.hpp"
#include <QDeadlineTimer>
#include <QLocalServer>
#include <QLocalSocket>
#include <QPointer>
#include <QSet>
#include <QTimer>

namespace manager::adapters {
class PreferenceServer final : public QObject {
  public:
    PreferenceServer(UiPreferenceStore &store, QString endpoint);
    ~PreferenceServer() override;
    bool listen();
    void broadcast();
    void set_home_assistant_fingerprint(QString fingerprint);
    void set_remote_network(application::remote_control::NetworkStatus network);
    bool home_assistant_pairing_open() const;
    void observe_home_assistant_pairing(std::function<void()> changed);
    bool redeem_home_assistant_code(const QByteArray &code_digest, const QByteArray &token_digest);

  private:
    UiPreferenceStore &store_;
    QString endpoint_;
    QLocalServer server_;
    QSet<QLocalSocket *> peers_;
    QString home_assistant_fingerprint_;
    application::remote_control::NetworkStatus network_;
    QPointer<QLocalSocket> pairing_owner_;
    QByteArray pairing_digest_;
    QDeadlineTimer pairing_deadline_;
    std::function<void()> pairing_changed_;
    void close_pairing(QLocalSocket *owner = nullptr);
    bool apply_pairing(QLocalSocket &socket, const QJsonObject &object);
    bool set_pairing_open(QLocalSocket &socket, bool open);
    bool issue_pairing_code(QLocalSocket &socket, const QByteArray &hash);
    void accept();
    void handle(QLocalSocket *socket);
    bool handle_frame(QLocalSocket *socket, const QJsonObject &object);
    bool apply(const QJsonObject &object);
    void send(QLocalSocket *socket, qint64 id = 0, bool ok = true);
};
class PreferenceClient final : public QObject, public application::PreferencePort {
  public:
    explicit PreferenceClient(QString endpoint);
    ~PreferenceClient() override;
    std::optional<application::UiPreferences> read() const override;
    application::PreferenceConnection connection() const override {
        return connection_;
    }
    void reconnect() override;
    std::string home_assistant_fingerprint() const override {
        return home_assistant_fingerprint_;
    }
    application::remote_control::NetworkStatus remote_network() const override {
        return network_;
    }
    bool set_home_assistant_pairing_open(bool open) override;
    bool issue_home_assistant_pairing_code(std::string_view digest) override;
    void on_connection_failure(std::function<void()> handler) {
        recovery_ = std::move(handler);
    }
    void observe_connection(const std::function<void()> &changed) override {
        connection_changed_ = changed;
    }
    bool update(std::string_view key, std::string_view value) override;
    bool reset_defaults() override;
    bool save_tray_presets(const std::vector<application::presets::Preset> &presets) override;
    void observe(std::function<void()> changed) override {
        changed_ = std::move(changed);
    }
    void observe_error(const std::function<void()> &error) override {
        error_ = error;
    }

  private:
    QString endpoint_;
    QLocalSocket socket_;
    QTimer reconnect_;
    QTimer deadline_;
    QSet<qint64> pending_;
    qint64 next_id_{1};
    bool compatible_{false};
    application::PreferenceConnection connection_{application::PreferenceConnection::Connecting};
    std::function<void()> connection_changed_;
    void set_connection(application::PreferenceConnection state);
    int reconnect_delay_{250};
    std::optional<application::UiPreferences> cache_;
    std::string home_assistant_fingerprint_;
    application::remote_control::NetworkStatus network_;
    std::function<void()> changed_;
    std::function<void()> error_;
    std::function<void()> recovery_;
    void connect_server();
    void schedule_reconnect();
    void receive();
    bool receive_frame(const QJsonObject &message);
    bool accept_snapshot(const QJsonObject &message);
    bool request(QJsonObject message);
    void fail();
};
} // namespace manager::adapters
