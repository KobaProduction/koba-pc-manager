#include "adapters/remote_control/websocket_server.hpp"
#include "adapters/remote_control/json_codec.hpp"
#include <QCryptographicHash>
#include <QDateTime>
#include <QElapsedTimer>
#include <QJsonDocument>
#include <QPointer>
#include <QSet>
#include <QSslKey>
#include <QSslSocket>
#include <QTimer>
#include <QUuid>
#include <QWebSocket>
#include <QWebSocketCorsAuthenticator>
#include <QWebSocketServer>
#include <algorithm>
#include <chrono>
#include <utility>

namespace manager::adapters::remote_control {
namespace {
namespace app = application::remote_control;
using namespace std::chrono_literals;
constexpr auto max_peers = 8;
constexpr auto max_frame_bytes = 64 * 1024;
constexpr auto max_outgoing_bytes = 128 * 1024;
constexpr auto request_limit = 10;
constexpr auto verifier_bytes = 32;
constexpr auto auth_timeout = 5s;
constexpr auto command_timeout = 10s;
constexpr auto origin = app::Origin::HomeAssistant;

bool id_character(QChar character) {
    const auto code = character.unicode();
    return (code >= 'A' && code <= 'Z') || (code >= 'a' && code <= 'z') || (code >= '0' && code <= '9') ||
           code == '-' || code == '_';
}
bool valid_id(const QString &id) {
    return !id.isEmpty() && id.size() <= 128 && std::ranges::all_of(id, id_character);
}
bool valid_token(const QByteArray &token) {
    return token.size() >= 32 && token.size() <= 128 &&
           std::ranges::all_of(token, [](char character) { return character >= '!' && character <= '~'; });
}
QByteArray digest(const QByteArray &token) {
    return QCryptographicHash::hash(token, QCryptographicHash::Sha256);
}
bool matches_token(const QByteArray &expected, const QByteArray &token) {
    const auto actual = digest(token);
    if (actual.size() != expected.size() || !valid_token(token))
        return false;
    unsigned int difference = 0;
    for (qsizetype index = 0; index < actual.size(); ++index) {
        const auto left = static_cast<unsigned int>(static_cast<unsigned char>(actual[index]));
        const auto right = static_cast<unsigned int>(static_cast<unsigned char>(expected[index]));
        difference |= left ^ right;
    }
    return difference == 0;
}
bool read_allowed(const app::Access &access) {
    return access.enabled && access.read;
}
enum class Route : std::uint8_t { Control, Pairing };
std::optional<Route> route_for(const QWebSocket &socket) {
    const auto url = socket.requestUrl();
    if (url.hasQuery() || url.hasFragment() || !url.userInfo().isEmpty())
        return std::nullopt;
    const auto path = url.path(QUrl::FullyEncoded);
    if (path == QStringLiteral("/redmibook/v1"))
        return Route::Control;
    if (path == QStringLiteral("/redmibook/v1/pair"))
        return Route::Pairing;
    return std::nullopt;
}
void reply(QWebSocket &socket, const QJsonObject &frame) {
    if (socket.state() != QAbstractSocket::ConnectedState)
        return;
    const auto bytes = QJsonDocument(frame).toJson(QJsonDocument::Compact);
    if (bytes.size() > max_frame_bytes || socket.bytesToWrite() > max_outgoing_bytes - bytes.size() - 32) {
        socket.abort();
        return;
    }
    socket.sendTextMessage(QString::fromUtf8(bytes));
}
QJsonObject command_reply(const QString &id, const app::Result &result) {
    auto frame = result_json(result);
    frame.insert(QStringLiteral("type"), QStringLiteral("result"));
    frame.insert(QStringLiteral("id"), id);
    return frame;
}
void reject(QWebSocket &socket) {
    socket.close(QWebSocketProtocol::CloseCodePolicyViolated);
}

struct Endpoint {
    std::shared_ptr<app::Service> service;
    QByteArray token_digest;
    QString device_id;
    QString name;
    QString epoch;
    qint64 revision{};
    WebSocketServer::PairingOpen pairing_open{};
    WebSocketServer::RedeemCode redeem_code{};
    QHash<QHostAddress, QString> interface_macs{};
    bool valid() const;
    QJsonObject state_frame() const;
};

bool Endpoint::valid() const {
    return service && token_digest.size() == verifier_bytes && valid_id(device_id) && !name.isEmpty() &&
           name.size() <= 128;
}
QJsonObject Endpoint::state_frame() const {
    const auto state = service->read(origin);
    return {{QStringLiteral("type"), QStringLiteral("state")},
            {QStringLiteral("epoch"), epoch},
            {QStringLiteral("revision"), revision},
            {QStringLiteral("status"), status_name(state.status)},
            {QStringLiteral("data"), snapshot_json(state.snapshot)},
            {QStringLiteral("capabilities"), capabilities_json(state.capabilities)},
            {QStringLiteral("access"), access_json(service->access(origin))}};
}

class Peer final : public QObject {
  public:
    Peer(QWebSocket &socket, std::shared_ptr<Endpoint> endpoint, Route route, QObject *parent);
    void publish(const QJsonObject &frame);
    void revoke();

  private:
    QWebSocket &socket_;
    std::shared_ptr<Endpoint> endpoint_;
    Route route_;
    QTimer auth_deadline_;
    QTimer command_deadline_;
    QElapsedTimer requests_;
    int request_count_{};
    bool authenticated_{};
    bool subscribed_{};
    bool pending_{};

    void receive(const QString &message);
    void authenticate(const QJsonObject &frame);
    void pair(const QJsonObject &frame);
    void request(const QJsonObject &frame);
    void command(const QJsonObject &frame, const QString &id);
    void complete(const QString &id, const app::Result &result);
    bool allow_request();
};

Peer::Peer(QWebSocket &socket, std::shared_ptr<Endpoint> endpoint, Route route, QObject *parent)
    : QObject(parent), socket_(socket), endpoint_(std::move(endpoint)), route_(route) {
    socket_.setParent(this);
    socket_.setMaxAllowedIncomingFrameSize(max_frame_bytes);
    socket_.setMaxAllowedIncomingMessageSize(max_frame_bytes);
    socket_.setReadBufferSize(max_frame_bytes);
    connect(&socket_, &QWebSocket::textMessageReceived, this, &Peer::receive);
    connect(&socket_, &QWebSocket::binaryMessageReceived, this, [this] { reject(socket_); });
    connect(&socket_, &QWebSocket::disconnected, this, &QObject::deleteLater);
    connect(&auth_deadline_, &QTimer::timeout, this, [this] { socket_.abort(); });
    connect(&command_deadline_, &QTimer::timeout, this,
            [this] { endpoint_->service->expire(std::chrono::steady_clock::now()); });
    auth_deadline_.setSingleShot(true);
    auth_deadline_.start(auth_timeout);
    command_deadline_.setSingleShot(true);
    command_deadline_.setTimerType(Qt::PreciseTimer);
    requests_.start();
}
bool Peer::allow_request() {
    if (requests_.hasExpired(1000)) {
        request_count_ = 0;
        requests_.restart();
    }
    return ++request_count_ <= request_limit;
}
void Peer::receive(const QString &message) {
    if (socket_.state() != QAbstractSocket::ConnectedState || !allow_request()) {
        socket_.abort();
        return;
    }
    const auto document = QJsonDocument::fromJson(message.toUtf8());
    if (!document.isObject()) {
        reject(socket_);
        return;
    }
    if (route_ == Route::Pairing)
        pair(document.object());
    else if (authenticated_)
        request(document.object());
    else
        authenticate(document.object());
}
bool pairing_frame(const QJsonObject &frame, const QString &device_id) {
    const auto expected = frame.value("device_id");
    return frame.size() == 4 && frame.value("type") == "pair" && frame.value("protocol") == 1 &&
           frame.value("code").isString() && expected.isString() &&
           (expected.toString().isEmpty() || expected == device_id);
}
void Peer::pair(const QJsonObject &frame) {
    if (!endpoint_->pairing_open || !endpoint_->pairing_open() || !endpoint_->redeem_code ||
        !pairing_frame(frame, endpoint_->device_id)) {
        reject(socket_);
        return;
    }
    const auto code = frame.value("code").toString().toUtf8();
    const auto token = valid_token(code) ? endpoint_->redeem_code(digest(code)) : QByteArray{};
    if (token.isEmpty()) {
        reject(socket_);
        return;
    }
    reply(socket_, {{"type", "pair_ok"},
                    {"protocol", 1},
                    {"device_id", endpoint_->device_id},
                    {"name", endpoint_->name},
                    {"token", QString::fromLatin1(token)}});
    socket_.close(QWebSocketProtocol::CloseCodeNormal);
}
bool auth_frame(const QJsonObject &frame) {
    return frame.size() == 3 && frame.value(QStringLiteral("type")) == QStringLiteral("auth") &&
           frame.value(QStringLiteral("protocol")) == 1 && frame.value(QStringLiteral("token")).isString();
}
void Peer::authenticate(const QJsonObject &frame) {
    if (!auth_frame(frame) ||
        !matches_token(endpoint_->token_digest, frame.value("token").toString().toUtf8()) ||
        !read_allowed(endpoint_->service->access(origin))) {
        reject(socket_);
        return;
    }
    authenticated_ = true;
    auth_deadline_.stop();
    QJsonObject identity{{QStringLiteral("type"), QStringLiteral("auth_ok")},
                         {QStringLiteral("protocol"), 1},
                         {QStringLiteral("device_id"), endpoint_->device_id},
                         {QStringLiteral("name"), endpoint_->name}};
    const auto mac = endpoint_->interface_macs.value(socket_.localAddress());
    if (!mac.isEmpty())
        identity.insert(QStringLiteral("mac_address"), mac);
    reply(socket_, identity);
}
void Peer::request(const QJsonObject &frame) {
    const auto id = frame.value(QStringLiteral("id")).toString();
    if (!valid_id(id) || !read_allowed(endpoint_->service->access(origin))) {
        reject(socket_);
        return;
    }
    const auto type = frame.value(QStringLiteral("type")).toString();
    if (type == QStringLiteral("command")) {
        command(frame, id);
        return;
    }
    if (frame.size() != 2 || (type != QStringLiteral("subscribe") && type != QStringLiteral("snapshot"))) {
        reply(socket_, command_reply(id, {app::Status::InvalidRequest, id.toStdString(), {}}));
        return;
    }
    subscribed_ = subscribed_ || type == QStringLiteral("subscribe");
    auto state = endpoint_->state_frame();
    state.insert(QStringLiteral("id"), id);
    reply(socket_, state);
}
void Peer::command(const QJsonObject &frame, const QString &id) {
    const auto value = frame.value(QStringLiteral("command"));
    const auto command =
        frame.size() == 3 && value.isObject() ? command_from_json(value.toObject()) : std::nullopt;
    if (!command || pending_) {
        const auto status = command ? app::Status::Busy : app::Status::InvalidRequest;
        reply(socket_, command_reply(id, {status, id.toStdString(), {}}));
        return;
    }
    pending_ = true;
    const auto deadline = std::chrono::steady_clock::now() + command_timeout;
    command_deadline_.start(command_timeout);
    const QPointer<Peer> receiver(this);
    endpoint_->service->submit(origin, id.toStdString(), *command, deadline,
                               [receiver, id](const app::Result &result) {
                                   if (receiver)
                                       receiver->complete(id, result);
                               });
}
void Peer::complete(const QString &id, const app::Result &result) {
    pending_ = false;
    command_deadline_.stop();
    if (authenticated_ && read_allowed(endpoint_->service->access(origin)))
        reply(socket_, command_reply(id, result));
    else
        reject(socket_);
}
void Peer::publish(const QJsonObject &frame) {
    if (!authenticated_)
        return;
    if (!read_allowed(endpoint_->service->access(origin)))
        reject(socket_);
    else if (subscribed_)
        reply(socket_, frame);
}
void Peer::revoke() {
    if (!authenticated_)
        return;
    authenticated_ = false;
    reject(socket_);
}

bool tls_ready(const QSslConfiguration &tls) {
    const auto certificate = tls.localCertificate();
    const auto now = QDateTime::currentDateTimeUtc();
    return QSslSocket::supportsSsl() && !certificate.isNull() && !tls.privateKey().isNull() &&
           now >= certificate.effectiveDate() && now < certificate.expiryDate();
}
} // namespace

struct WebSocketServer::State {
    std::shared_ptr<Endpoint> endpoint;
    std::unique_ptr<QWebSocketServer> listener;
    QSet<Peer *> peers;
    QString error;
    bool open(const QHostAddress &address, quint16 port, std::optional<QSslConfiguration> tls,
              WebSocketServer &owner);
    void accept(WebSocketServer &owner);
};

void WebSocketServer::State::accept(WebSocketServer &owner) {
    while (auto *socket = listener->nextPendingConnection()) {
        const auto route = route_for(*socket);
        const bool closed_pairing =
            route == Route::Pairing && (!endpoint->pairing_open || !endpoint->pairing_open());
        if (peers.size() >= max_peers || !route || closed_pairing) {
            socket->abort();
            socket->deleteLater();
            continue;
        }
        auto *peer = new Peer(*socket, endpoint, *route, &owner);
        peers.insert(peer);
        QObject::connect(peer, &QObject::destroyed, &owner, [this, peer] { peers.remove(peer); });
    }
}
bool WebSocketServer::State::open(const QHostAddress &address, quint16 port,
                                  std::optional<QSslConfiguration> tls, WebSocketServer &owner) {
    listener = std::make_unique<QWebSocketServer>(QStringLiteral("RedmiBook Manager"),
                                                  tls ? QWebSocketServer::SecureMode
                                                      : QWebSocketServer::NonSecureMode);
    if (tls) {
        tls->setProtocol(QSsl::TlsV1_2OrLater);
        listener->setSslConfiguration(*tls);
    }
    listener->setMaxPendingConnections(max_peers);
    listener->setHandshakeTimeout(auth_timeout);
    QObject::connect(listener.get(), &QWebSocketServer::newConnection, &owner,
                     [this, &owner] { accept(owner); });
    QObject::connect(
        listener.get(), &QWebSocketServer::originAuthenticationRequired, &owner,
        [](QWebSocketCorsAuthenticator *request) { request->setAllowed(request->origin().isEmpty()); });
    if (!listener->listen(address, port)) {
        error = listener->errorString();
        listener.reset();
        return false;
    }
    endpoint->epoch = QUuid::createUuid().toString(QUuid::WithoutBraces);
    endpoint->revision = 0;
    error.clear();
    return true;
}
WebSocketServer::WebSocketServer(std::shared_ptr<app::Service> service, QByteArray token_digest,
                                 QString device_id, QString name, QObject *parent)
    : QObject(parent), state_(std::make_unique<State>()) {
    state_->endpoint = std::make_shared<Endpoint>(
        Endpoint{std::move(service), std::move(token_digest), std::move(device_id), std::move(name), {}, 0});
}
WebSocketServer::~WebSocketServer() {
    close();
}
bool WebSocketServer::listen(const QHostAddress &address, quint16 port, const QSslConfiguration &tls) {
    close();
    if (address.isNull() || !tls_ready(tls)) {
        state_->error = QStringLiteral("A valid TLS certificate and private key are required");
        return false;
    }
    if (!state_->endpoint->valid()) {
        state_->error = QStringLiteral("Invalid Home Assistant server configuration");
        return false;
    }
    return state_->open(address, port, tls, *this);
}
bool WebSocketServer::listen_loopback_for_test() {
    close();
    return state_->endpoint->valid() && state_->open(QHostAddress::LocalHost, 0, std::nullopt, *this);
}
void WebSocketServer::set_pairing(PairingOpen open, RedeemCode redeem) {
    state_->endpoint->pairing_open = std::move(open);
    state_->endpoint->redeem_code = std::move(redeem);
}
void WebSocketServer::set_interface_macs(QHash<QHostAddress, QString> macs) {
    state_->endpoint->interface_macs = std::move(macs);
}
void WebSocketServer::set_token_digest(QByteArray verifier) {
    if (state_->endpoint->token_digest == verifier)
        return;
    state_->endpoint->token_digest = std::move(verifier);
    for (auto *peer : std::as_const(state_->peers))
        peer->revoke();
}
void WebSocketServer::close() {
    state_->listener.reset();
    const auto peers = std::exchange(state_->peers, {});
    for (auto *peer : peers) {
        QObject::disconnect(peer, nullptr, this, nullptr);
        delete peer;
    }
}
bool WebSocketServer::is_listening() const {
    return state_->listener && state_->listener->isListening();
}
quint16 WebSocketServer::port() const {
    return state_->listener ? state_->listener->serverPort() : 0;
}
QString WebSocketServer::error_string() const {
    return state_->error;
}
void WebSocketServer::publish() {
    if (!is_listening())
        return;
    ++state_->endpoint->revision;
    const auto frame = state_->endpoint->state_frame();
    for (auto *peer : std::as_const(state_->peers))
        peer->publish(frame);
}
} // namespace manager::adapters::remote_control
