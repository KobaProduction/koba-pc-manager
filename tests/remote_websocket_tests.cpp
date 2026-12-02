#include "adapters/remote_control/websocket_server.hpp"
#include <QCoreApplication>
#include <QCryptographicHash>
#include <QEventLoop>
#include <QJsonDocument>
#include <QJsonObject>
#include <QTimer>
#include <QWebSocket>
#include <chrono>
#include <iostream>
#include <memory>
#include <optional>
#include <utility>

namespace {
namespace app = manager::application::remote_control;
namespace wire = manager::adapters::remote_control;
using namespace std::chrono_literals;
constexpr auto token = "fixture-token-0123456789abcdefghijklmnopqrst";

struct FakeGateway final : app::GatewayPort {
    app::Snapshot current;
    int executions{};
    bool defer{};
    app::Completion pending;

    app::Capabilities capabilities() const override {
        app::Capabilities caps;
        caps.status = app::Status::Confirmed;
        caps.brightness = true;
        caps.lock = true;
        caps.shutdown = true;
        return caps;
    }
    app::Snapshot snapshot() const override {
        return current;
    }
    bool execute(app::Command, app::TimePoint, app::Completion complete, app::DispatchGuard guard) override {
        if (!guard()) {
            complete({app::Status::Denied, {}, {}});
            return true;
        }
        ++executions;
        if (defer)
            pending = std::move(complete);
        else
            complete({app::Status::Accepted, {}, {}});
        return true;
    }
};

app::Policy test_policy() {
    return {.mcp = {},
            .home_assistant = {.enabled = true, .read = true, .control = true, .allow_lock = true}};
}

struct Fixture {
    std::shared_ptr<FakeGateway> hardware = std::make_shared<FakeGateway>();
    std::shared_ptr<app::Service> service = std::make_shared<app::Service>(hardware, test_policy());
    wire::WebSocketServer server{service, QCryptographicHash::hash(token, QCryptographicHash::Sha256),
                                 QStringLiteral("device-id"), QStringLiteral("Test laptop")};

    Fixture() {
        hardware->current.status = app::Status::Confirmed;
        hardware->current.brightness = {35, app::ObservationStatus::Known, 1};
    }
};

class Client {
  public:
    Client();
    bool connect(quint16 port, const QString &path = QStringLiteral("/redmibook/v1"));
    std::optional<QJsonObject> exchange(const QJsonObject &frame);
    std::optional<QJsonObject> next();
    bool rejected(const QJsonObject &frame);
    void send(const QJsonObject &frame);

  private:
    QWebSocket socket_;
    QEventLoop loop_;
    std::optional<QJsonObject> latest_;
    void wait();
};

Client::Client() {
    QObject::connect(&socket_, &QWebSocket::connected, &loop_, &QEventLoop::quit);
    QObject::connect(&socket_, &QWebSocket::disconnected, &loop_, &QEventLoop::quit);
    QObject::connect(&socket_, &QWebSocket::textMessageReceived, &loop_, [this](const QString &message) {
        latest_ = QJsonDocument::fromJson(message.toUtf8()).object();
        loop_.quit();
    });
}
void Client::wait() {
    QTimer deadline;
    QObject::connect(&deadline, &QTimer::timeout, &loop_, &QEventLoop::quit);
    deadline.setSingleShot(true);
    deadline.start(1500ms);
    loop_.exec();
}
bool Client::connect(quint16 port, const QString &path) {
    socket_.open(QUrl(QStringLiteral("ws://127.0.0.1:%1%2").arg(port).arg(path)));
    wait();
    return socket_.state() == QAbstractSocket::ConnectedState;
}
void Client::send(const QJsonObject &frame) {
    socket_.sendTextMessage(QString::fromUtf8(QJsonDocument(frame).toJson(QJsonDocument::Compact)));
}
std::optional<QJsonObject> Client::next() {
    if (!latest_)
        wait();
    return std::exchange(latest_, {});
}
std::optional<QJsonObject> Client::exchange(const QJsonObject &frame) {
    send(frame);
    return next();
}
bool Client::rejected(const QJsonObject &frame) {
    send(frame);
    wait();
    return socket_.state() == QAbstractSocket::UnconnectedState && !latest_;
}

QJsonObject auth(const QString &value = QString::fromLatin1(token)) {
    return {{QStringLiteral("type"), QStringLiteral("auth")},
            {QStringLiteral("protocol"), 1},
            {QStringLiteral("token"), value}};
}
QJsonObject command(const QString &id, const QString &action, const QJsonObject &parameters = {}) {
    return {{QStringLiteral("type"), QStringLiteral("command")},
            {QStringLiteral("id"), id},
            {QStringLiteral("command"),
             QJsonObject{{QStringLiteral("action"), action}, {QStringLiteral("parameters"), parameters}}}};
}
bool authenticated(Client &client, quint16 port) {
    if (!client.connect(port))
        return false;
    const auto reply = client.exchange(auth());
    return reply && reply->value("type") == "auth_ok" && reply->value("device_id") == "device-id" &&
           reply->value("protocol") == 1;
}
bool auth_required() {
    Fixture fixture;
    if (fixture.server.listen(QHostAddress::Any, 0, {}) || !fixture.server.listen_loopback_for_test())
        return false;
    const auto mac = QStringLiteral("02:00:00:00:00:01");
    fixture.server.set_interface_macs({{QHostAddress::LocalHost, mac}});
    Client unauthenticated;
    Client wrong_token;
    Client authorized;
    const auto port = fixture.server.port();
    if (!unauthenticated.connect(port) ||
        !unauthenticated.rejected(command("lock-preauth", "session.lock")) || !wrong_token.connect(port) ||
        !wrong_token.rejected(auth(QString(48, u'x'))) || !authorized.connect(port))
        return false;
    const auto reply = authorized.exchange(auth());
    return reply && reply->value("type") == "auth_ok" && reply->value("mac_address") == mac &&
           fixture.hardware->executions == 0;
}
const auto pairing_path = QStringLiteral("/redmibook/v1/pair");
QJsonObject pair_request() {
    return {{"type", "pair"}, {"protocol", 1}, {"device_id", "device-id"}, {"code", QString(43, u'x')}};
}
bool pairing_endpoint_absent(quint16 port) {
    Client client;
    return !client.connect(port, pairing_path) || !client.exchange(pair_request());
}
bool pairing_requires_open_page() {
    Fixture fixture;
    bool page_open{};
    int redemption_attempts{};
    fixture.server.set_pairing([&] { return page_open; },
                               [&](const QByteArray &) {
                                   ++redemption_attempts;
                                   return QByteArray(43, 's');
                               });
    if (!fixture.server.listen_loopback_for_test() || !pairing_endpoint_absent(fixture.server.port()))
        return false;
    page_open = true;
    Client pending;
    if (!pending.connect(fixture.server.port(), pairing_path))
        return false;
    page_open = false;
    Client established;
    return pending.rejected(pair_request()) && redemption_attempts == 0 &&
           authenticated(established, fixture.server.port());
}
bool new_credential_is_required(quint16 port, const QString &value) {
    Client old;
    Client replacement;
    if (!old.connect(port) || !old.rejected(auth()) || !replacement.connect(port))
        return false;
    const auto accepted = replacement.exchange(auth(value));
    return accepted && accepted->value("type") == "auth_ok";
}
bool pairing_returns_separate_credential() {
    Fixture fixture;
    const QByteArray issued(43, 's');
    fixture.server.set_pairing([] { return true; },
                               [&](const QByteArray &) {
                                   fixture.server.set_token_digest(
                                       QCryptographicHash::hash(issued, QCryptographicHash::Sha256));
                                   return QByteArray(issued);
                               });
    if (!fixture.server.listen_loopback_for_test())
        return false;
    Client pair;
    if (!pair.connect(fixture.server.port(), pairing_path))
        return false;
    const auto response = pair.exchange(pair_request());
    return response && response->value("type") == "pair_ok" &&
           response->value("token") == QString::fromLatin1(issued) &&
           new_credential_is_required(fixture.server.port(), response->value("token").toString());
}
bool snapshots_and_revocation() {
    Fixture fixture;
    Client client;
    if (!fixture.server.listen_loopback_for_test() || !authenticated(client, fixture.server.port()))
        return false;
    const auto initial = client.exchange({{"type", "subscribe"}, {"id", "sub-1"}});
    if (!initial || initial->value("id") != "sub-1" || initial->value("type") != "state" ||
        initial->value("data").toObject().value("brightness") != 35)
        return false;
    fixture.hardware->current.brightness.value = 51;
    fixture.server.publish();
    const auto update = client.next();
    if (!update || update->contains("id") || update->value("epoch") != initial->value("epoch") ||
        update->value("revision").toInteger() <= initial->value("revision").toInteger() ||
        update->value("data").toObject().value("brightness") != 51)
        return false;
    fixture.service->set_policy({});
    return client.rejected({{"type", "snapshot"}, {"id", "after-revoke"}});
}
bool result_is(Client &client, const QJsonObject &frame, const QString &status) {
    const auto result = client.exchange(frame);
    return result && result->value("type") == "result" && result->value("id") == frame.value("id") &&
           result->value("status") == status;
}
bool commands_are_scoped() {
    Fixture fixture;
    Client client;
    if (!fixture.server.listen_loopback_for_test() || !authenticated(client, fixture.server.port()))
        return false;
    auto injected_origin = command("bad-origin", "session.lock");
    injected_origin.insert(QStringLiteral("origin"), QStringLiteral("mcp"));
    return result_is(client, injected_origin, "invalid_request") &&
           result_is(client, command("unlock", "session.unlock"), "invalid_request") &&
           result_is(client, command("shutdown", "system.shutdown"), "denied") &&
           result_is(client, command("lock", "session.lock"), "accepted") &&
           result_is(client, command("lock", "session.lock"), "invalid_request") &&
           fixture.hardware->executions == 1;
}
bool late_completion_after_disconnect() {
    Fixture fixture;
    Client client;
    if (!fixture.server.listen_loopback_for_test() || !authenticated(client, fixture.server.port()))
        return false;
    fixture.hardware->defer = true;
    client.send(command("async-lock", "session.lock"));
    const auto overlap = client.exchange(command("overlap", "session.lock"));
    if (!overlap || overlap->value("status") != "busy" || !fixture.hardware->pending)
        return false;
    fixture.server.close();
    auto finish = std::move(fixture.hardware->pending);
    finish({app::Status::Accepted, {}, {}});
    return fixture.hardware->executions == 1;
}
} // namespace

int main(int argc, char **argv) {
    QCoreApplication app(argc, argv);
    const bool passed = auth_required() && pairing_requires_open_page() &&
                        pairing_returns_separate_credential() && snapshots_and_revocation() &&
                        commands_are_scoped() && late_completion_after_disconnect();
    if (!passed)
        std::cerr << "Home Assistant WebSocket contract failed\n";
    return passed ? 0 : 1;
}
