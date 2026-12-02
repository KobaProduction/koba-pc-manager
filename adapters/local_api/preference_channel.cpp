#include "adapters/local_api/preference_channel.hpp"
#include "adapters/local_api/remote_network_codec.hpp"
#include "adapters/storage/ui_preferences/presets_codec.hpp"
#include "application/runtime/build_identity.hpp"
#include <QJsonArray>
#include <QJsonDocument>
#include <algorithm>
#include <chrono>

namespace manager::adapters {
namespace {
constexpr qint64 frame_limit = 131072;
constexpr auto pairing_code_lifetime = std::chrono::minutes(5);
bool matches_pairing_digest(const QByteArray &issued, const QByteArray &received) {
    if (issued.size() != 32 || received.size() != issued.size())
        return false;
    unsigned int difference{};
    for (qsizetype index = 0; index < issued.size(); ++index) {
        const auto left = static_cast<unsigned int>(static_cast<unsigned char>(issued[index]));
        const auto right = static_cast<unsigned int>(static_cast<unsigned char>(received[index]));
        difference |= left ^ right;
    }
    return difference == 0;
}
QByteArray frame(QJsonObject object) {
    object.insert("protocol", 1);
    object.insert("version", manager::application::build_identity::version);
    object.insert("build", manager::application::build_identity::payload);
    return QJsonDocument(object).toJson(QJsonDocument::Compact) + '\n';
}
bool compatible(const QJsonObject &object) {
    return object.value("protocol").toInt() == 1 &&
           object.value("version") == manager::application::build_identity::version &&
           object.value("build") == manager::application::build_identity::payload;
}
} // namespace
PreferenceServer::PreferenceServer(UiPreferenceStore &store, QString endpoint)
    : store_(store), endpoint_(std::move(endpoint)) {
    connect(&server_, &QLocalServer::newConnection, this, &PreferenceServer::accept);
    store_.observe_error([this] {
        for (auto *peer : peers_)
            peer->write(frame({{"error", "save-failed"}, {"ok", false}}));
    });
}
PreferenceServer::~PreferenceServer() {
    for (auto *peer : peers_) {
        peer->disconnect(this);
        peer->abort();
    }
    peers_.clear();
    store_.observe({});
    store_.observe_error({});
}
bool PreferenceServer::listen() {
    server_.setSocketOptions(QLocalServer::UserAccessOption);
    server_.setMaxPendingConnections(16);
    QLocalServer::removeServer(endpoint_);
    return server_.listen(endpoint_);
}
void PreferenceServer::accept() {
    while (server_.hasPendingConnections()) {
        auto *socket = server_.nextPendingConnection();
        socket->setReadBufferSize(frame_limit + 1);
        if (peers_.size() >= 16) {
            socket->abort();
            socket->deleteLater();
            continue;
        }
        peers_.insert(socket);
        connect(socket, &QLocalSocket::readyRead, this, [this, socket] { handle(socket); });
        connect(socket, &QLocalSocket::disconnected, this, [this, socket] {
            close_pairing(socket);
            peers_.remove(socket);
            socket->deleteLater();
        });
        QTimer::singleShot(5000, socket, [socket] {
            if (!socket->property("qualified").toBool())
                socket->abort();
        });
    }
}
void PreferenceServer::send(QLocalSocket *socket, qint64 id, bool ok) {
    if (socket->bytesToWrite() > frame_limit * 2) {
        socket->abort();
        return;
    }
    if (!store_.read()) {
        socket->write(frame({{"id", id}, {"ok", false}, {"error", "invalid-settings"}}));
        return;
    }
    socket->write(frame({{"id", id},
                         {"ok", ok},
                         {"snapshot", QJsonDocument::fromJson(store_.snapshot()).object()},
                         {"homeAssistantFingerprint", home_assistant_fingerprint_},
                         {"remoteNetwork", encode_remote_network(network_)}}));
}
void PreferenceServer::set_home_assistant_fingerprint(QString fingerprint) {
    if (fingerprint != home_assistant_fingerprint_) {
        home_assistant_fingerprint_ = std::move(fingerprint);
        broadcast();
    }
}
void PreferenceServer::set_remote_network(application::remote_control::NetworkStatus network) {
    if (network != network_) {
        network_ = std::move(network);
        broadcast();
    }
}
void PreferenceServer::broadcast() {
    if (pairing_owner_ && !home_assistant_pairing_open())
        close_pairing();
    const auto peers = peers_;
    for (auto *peer : peers)
        if (peer->property("qualified").toBool())
            send(peer);
}
void PreferenceServer::handle(QLocalSocket *socket) {
    if (!socket->canReadLine() && socket->bytesAvailable() > frame_limit) {
        socket->abort();
        return;
    }
    while (socket->canReadLine()) {
        const auto object = QJsonDocument::fromJson(socket->readLine(frame_limit + 1)).object();
        if (!handle_frame(socket, object))
            return;
    }
}
bool PreferenceServer::handle_frame(QLocalSocket *socket, const QJsonObject &object) {
    if (!compatible(object)) {
        socket->write(frame({{"ok", false}, {"error", "incompatible"}}));
        socket->disconnectFromServer();
        return false;
    }
    const auto id = object.value("id").toInteger();
    if (object.value("op") == "hello") {
        socket->setProperty("qualified", true);
        send(socket, id);
        return true;
    }
    if (!socket->property("qualified").toBool()) {
        socket->abort();
        return false;
    }
    const auto op = object.value("op");
    const bool pairing = op == "haPairingOpen" || op == "haPairingCode";
    send(socket, id, pairing ? apply_pairing(*socket, object) : apply(object));
    return true;
}
void PreferenceServer::observe_home_assistant_pairing(std::function<void()> changed) {
    pairing_changed_ = std::move(changed);
}
bool PreferenceServer::home_assistant_pairing_open() const {
    if (!pairing_owner_ || pairing_owner_->state() != QLocalSocket::ConnectedState)
        return false;
    const auto current = store_.read();
    return current && current->home_assistant.enabled;
}
void PreferenceServer::close_pairing(QLocalSocket *owner) {
    if (!pairing_owner_ || (owner && owner != pairing_owner_))
        return;
    pairing_owner_.clear();
    pairing_digest_.clear();
    if (pairing_changed_)
        pairing_changed_();
}
bool PreferenceServer::apply_pairing(QLocalSocket &socket, const QJsonObject &object) {
    if (object.value("op") == "haPairingCode")
        return issue_pairing_code(socket, object.value("digest").toString().toLatin1());
    const auto open = object.value("open");
    return open.isBool() && set_pairing_open(socket, open.toBool());
}
bool PreferenceServer::set_pairing_open(QLocalSocket &socket, bool open) {
    if (!open) {
        close_pairing(&socket);
        return true;
    }
    const auto current = store_.read();
    if (!current || !current->home_assistant.enabled || (pairing_owner_ && pairing_owner_ != &socket))
        return false;
    if (!pairing_owner_) {
        pairing_owner_ = &socket;
        if (pairing_changed_)
            pairing_changed_();
    }
    return true;
}
bool PreferenceServer::issue_pairing_code(QLocalSocket &socket, const QByteArray &hash) {
    if (pairing_owner_ != &socket || !home_assistant_pairing_open() ||
        !application::remote_control::is_lower_hex(hash.toStdString(), 64))
        return false;
    pairing_digest_ = QByteArray::fromHex(hash);
    pairing_deadline_ = QDeadlineTimer(pairing_code_lifetime, Qt::PreciseTimer);
    return true;
}
bool PreferenceServer::redeem_home_assistant_code(const QByteArray &code_digest,
                                                  const QByteArray &token_digest) {
    if (!home_assistant_pairing_open() || pairing_deadline_.hasExpired() ||
        !matches_pairing_digest(pairing_digest_, code_digest) ||
        !store_.update_home_assistant_verifier(token_digest))
        return false;
    pairing_digest_.clear();
    return true;
}
bool PreferenceServer::apply(const QJsonObject &object) {
    const auto op = object.value("op").toString();
    const auto current = store_.read();
    const auto key_name = object.value("key");
    const bool destructive =
        key_name == "trayPresets" || key_name == "homeAssistant" || key_name == "mcp" || op == "reset";
    if (destructive &&
        (!current || object.value("revision").toInteger(-1) != static_cast<qint64>(current->revision)))
        return false;
    if (op == "reset")
        return store_.reset_defaults();
    if (op != "update")
        return false;
    const auto key = object.value("key").toString();
    const QStringList allowed{"language",          "theme",          "osdPosition",
                              "osdScreen",         "trayAutostart",  "design",
                              "autoUpdates",       "roundedCorners", "osdSound",
                              "refreshCycleRates", "fnSAction",      "vendorKeyAction",
                              "batteryIntervalMs", "traySections",   "trayPresets",
                              "osdEnabled",        "homeAssistant",  "mcp"};
    return allowed.contains(key) &&
           store_.update(key.toStdString(), object.value("value").toString().toStdString());
}
PreferenceClient::PreferenceClient(QString endpoint) : endpoint_(std::move(endpoint)) {
    reconnect_.setSingleShot(true);
    reconnect_.setInterval(1000);
    deadline_.setSingleShot(true);
    deadline_.setInterval(5000);
    connect(&reconnect_, &QTimer::timeout, this, &PreferenceClient::connect_server);
    connect(&deadline_, &QTimer::timeout, this, [this] {
        fail();
        socket_.abort();
    });
    connect(&socket_, &QLocalSocket::connected, this, [this] {
        socket_.write(frame({{"op", "hello"}, {"id", 0}}));
        deadline_.start();
    });
    connect(&socket_, &QLocalSocket::readyRead, this, &PreferenceClient::receive);
    connect(&socket_, &QLocalSocket::disconnected, this, [this] {
        fail();
        schedule_reconnect();
    });
    connect(&socket_, &QLocalSocket::errorOccurred, this, [this] {
        fail();
        schedule_reconnect();
    });
    socket_.setReadBufferSize(frame_limit + 1);
    QTimer::singleShot(0, this, &PreferenceClient::connect_server);
}
void PreferenceClient::set_connection(application::PreferenceConnection state) {
    if (connection_ == state)
        return;
    connection_ = state;
    const auto notify = connection_changed_;
    if (notify)
        notify();
}
void PreferenceClient::reconnect() {
    reconnect_.stop();
    socket_.abort();
    set_connection(application::PreferenceConnection::Connecting);
    reconnect_delay_ = 250;
    connect_server();
}
void PreferenceClient::connect_server() {
    if (socket_.state() == QLocalSocket::UnconnectedState)
        socket_.connectToServer(endpoint_);
}
void PreferenceClient::schedule_reconnect() {
    if (reconnect_.isActive())
        return;
    reconnect_.start(reconnect_delay_);
    reconnect_delay_ = std::min(10000, reconnect_delay_ * 2);
}
PreferenceClient::~PreferenceClient() {
    socket_.disconnect(this);
    socket_.abort();
}
std::optional<application::UiPreferences> PreferenceClient::read() const {
    return cache_;
}
void PreferenceClient::fail() {
    compatible_ = false;
    if (connection_ != application::PreferenceConnection::Incompatible)
        set_connection(application::PreferenceConnection::Unavailable);
    deadline_.stop();
    const bool lost = !pending_.isEmpty();
    pending_.clear();
    if (lost && error_)
        error_();
    if (recovery_)
        recovery_();
}
void PreferenceClient::receive() {
    if (!socket_.canReadLine() && socket_.bytesAvailable() > frame_limit) {
        socket_.abort();
        return;
    }
    while (socket_.canReadLine()) {
        const auto message = QJsonDocument::fromJson(socket_.readLine(frame_limit + 1)).object();
        if (!receive_frame(message))
            return;
    }
}
bool PreferenceClient::receive_frame(const QJsonObject &message) {
    if (!compatible(message)) {
        set_connection(application::PreferenceConnection::Incompatible);
        socket_.abort();
        return false;
    }
    if (message.value("error") == "invalid-settings") {
        fail();
        socket_.abort();
        return false;
    }
    const bool snapshot = accept_snapshot(message);
    pending_.remove(message.value("id").toInteger());
    if (pending_.isEmpty())
        deadline_.stop();
    if ((!message.value("ok").toBool() || !snapshot) && error_)
        error_();
    return true;
}
bool PreferenceClient::accept_snapshot(const QJsonObject &message) {
    const auto snapshot = UiPreferenceStore::decode_snapshot(
        QJsonDocument(message.value("snapshot").toObject()).toJson(QJsonDocument::Compact));
    if (!snapshot || message.contains("error"))
        return false;
    cache_ = snapshot;
    home_assistant_fingerprint_ = message.value("homeAssistantFingerprint").toString().toStdString();
    network_ = decode_remote_network(message.value("remoteNetwork").toObject());
    compatible_ = true;
    set_connection(application::PreferenceConnection::Ready);
    reconnect_delay_ = 250;
    const auto notify = changed_;
    if (notify)
        notify();
    return true;
}
bool PreferenceClient::request(QJsonObject message) {
    if (!compatible_ || !cache_ || socket_.state() != QLocalSocket::ConnectedState || pending_.size() >= 16)
        return false;
    const auto id = next_id_++;
    const auto key = message.value("key");
    if (key == "trayPresets" || key == "homeAssistant" || key == "mcp" || message.value("op") == "reset")
        message.insert("revision", static_cast<qint64>(cache_->revision));
    message.insert("id", id);
    const auto bytes = frame(message);
    if (bytes.size() > frame_limit || socket_.write(bytes) < 0)
        return false;
    pending_.insert(id);
    if (!deadline_.isActive())
        deadline_.start();
    return true;
}
bool PreferenceClient::update(std::string_view key, std::string_view value) {
    return request({{"op", "update"},
                    {"key", QString::fromUtf8(key.data(), static_cast<qsizetype>(key.size()))},
                    {"value", QString::fromUtf8(value.data(), static_cast<qsizetype>(value.size()))}});
}
bool PreferenceClient::set_home_assistant_pairing_open(bool open) {
    return request({{"op", "haPairingOpen"}, {"open", open}});
}
bool PreferenceClient::issue_home_assistant_pairing_code(std::string_view digest) {
    return request({{"op", "haPairingCode"},
                    {"digest", QString::fromLatin1(digest.data(), static_cast<qsizetype>(digest.size()))}});
}
bool PreferenceClient::reset_defaults() {
    return request({{"op", "reset"}});
}
bool PreferenceClient::save_tray_presets(const std::vector<application::presets::Preset> &presets) {
    if (!application::presets::valid(presets))
        return false;
    return update("trayPresets",
                  QJsonDocument(encode_presets(presets)).toJson(QJsonDocument::Compact).toStdString());
}
} // namespace manager::adapters
