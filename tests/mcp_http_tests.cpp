#include "adapters/remote_control/mcp_dispatcher.hpp"
#include "adapters/remote_control/mcp_http_server.hpp"
#include "adapters/remote_control/server_identity.hpp"
#include <QCoreApplication>
#include <QCryptographicHash>
#include <QEventLoop>
#include <QJsonDocument>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QTemporaryDir>
#include <QTimer>
#include <iostream>

namespace {
namespace app = manager::application::remote_control;
namespace wire = manager::adapters::remote_control;
constexpr auto token = "test-mcp-01234567890123456789-abcdefghijklmnopqrst";
constexpr auto initialize =
    R"({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}})";
constexpr auto initialized = R"({"jsonrpc":"2.0","method":"notifications/initialized"})";
constexpr auto tools = R"({"jsonrpc":"2.0","id":2,"method":"tools/list"})";
constexpr auto lock =
    R"({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"redmibook_lock","arguments":{"operation_id":"6c98c281-d632-4d0e-bd11-b8dc544d8af8"}}})";

class Gateway final : public app::GatewayPort {
  public:
    int writes{};

    app::Capabilities capabilities() const override {
        app::Capabilities result;
        result.status = app::Status::Confirmed;
        result.lock = true;
        result.shutdown = true;
        return result;
    }
    app::Snapshot snapshot() const override {
        app::Snapshot state;
        state.status = app::Status::Confirmed;
        return state;
    }
    bool execute(app::Command command, app::TimePoint, app::Completion complete,
                 app::DispatchGuard guard) override {
        if (!guard() || !std::holds_alternative<app::LockSession>(command))
            return false;
        ++writes;
        complete({app::Status::Accepted, {}, {}});
        return true;
    }
};

app::Policy test_policy() {
    return {.mcp = {.enabled = true, .read = true, .control = true, .allow_lock = true},
            .home_assistant = {}};
}
struct Reply {
    int code{};
    QByteArray bytes;
    QByteArray content_type;
    QByteArray allow;
    QJsonObject json() const {
        return QJsonDocument::fromJson(bytes).object();
    }
};
Reply wait_for(QNetworkReply &network_reply) {
    QEventLoop loop;
    QTimer deadline;
    deadline.setSingleShot(true);
    QObject::connect(&network_reply, &QNetworkReply::finished, &loop, &QEventLoop::quit);
    QObject::connect(&deadline, &QTimer::timeout, &loop, &QEventLoop::quit);
    deadline.start(3000);
    if (!network_reply.isFinished())
        loop.exec();
    if (!network_reply.isFinished())
        network_reply.abort();
    Reply result{network_reply.attribute(QNetworkRequest::HttpStatusCodeAttribute).toInt(),
                 network_reply.readAll(), network_reply.rawHeader("Content-Type"),
                 network_reply.rawHeader("Allow")};
    network_reply.deleteLater();
    return result;
}
class Fixture final {
  public:
    explicit Fixture(bool network) : network_(network) {
        if (!network_) {
            server_.listen_local(0);
            return;
        }
        const QTemporaryDir directory;
        const std::vector<std::string> hosts{"127.0.0.1", "192.0.2.42"};
        if (directory.isValid()) {
            const auto identity = wire::make_mcp_lan_identity(directory.path(), hosts);
            ca_ = QSslCertificate::fromData(identity.authority_pem);
            server_.listen_lan(0, identity.tls, hosts);
        }
    }
    bool ready() const {
        return server_.is_listening();
    }
    int writes() const {
        return gateway_->writes;
    }
    QNetworkRequest request() const;
    Reply send(const QNetworkRequest &request, QByteArrayView body);

  private:
    std::shared_ptr<Gateway> gateway_ = std::make_shared<Gateway>();
    std::shared_ptr<app::Service> service_ = std::make_shared<app::Service>(gateway_, test_policy());
    wire::McpDispatcher dispatcher_{service_};
    wire::McpHttpServer server_{dispatcher_, QCryptographicHash::hash(token, QCryptographicHash::Sha256)};
    QNetworkAccessManager manager_;
    bool network_;
    QList<QSslCertificate> ca_;
};
QNetworkRequest Fixture::request() const {
    const auto scheme = network_ ? QStringLiteral("https") : QStringLiteral("http");
    QNetworkRequest request(QUrl(QStringLiteral("%1://127.0.0.1:%2/mcp").arg(scheme).arg(server_.port())));
    if (network_) {
        auto tls = QSslConfiguration::defaultConfiguration();
        tls.setCaCertificates(ca_);
        request.setSslConfiguration(tls);
    }
    request.setRawHeader("Accept", "application/json, text/event-stream");
    request.setRawHeader("Authorization", QByteArray("Bearer ") + token);
    request.setRawHeader("Content-Type", "application/json; charset=utf-8");
    request.setRawHeader("MCP-Protocol-Version", "2025-11-25");
    return request;
}
Reply Fixture::send(const QNetworkRequest &request, QByteArrayView body) {
    if (body.isNull())
        return wait_for(*manager_.get(request));
    return wait_for(*manager_.post(request, body.toByteArray()));
}
bool security_headers(Fixture &fixture) {
    auto request = fixture.request();
    request.setRawHeader("Authorization", "Bearer wrong-token");
    if (fixture.send(request, tools).code != 401)
        return false;
    request = fixture.request();
    request.setRawHeader("Origin", "https://foreign.example");
    if (fixture.send(request, lock).code != 403 || fixture.writes() != 0)
        return false;
    request = fixture.request();
    request.setRawHeader("Host", "foreign.example");
    if (fixture.send(request, lock).code != 403 || fixture.writes() != 0)
        return false;
    request = fixture.request();
    request.setRawHeader("Accept", "application/json, text/event-stream;q=0");
    return fixture.send(request, tools).code == 406;
}
bool transport(Fixture &fixture) {
    const auto request = fixture.request();
    auto no_version = request;
    no_version.setRawHeader("MCP-Protocol-Version", {});
    const auto hello = fixture.send(no_version, initialize);
    const auto methods = fixture.send(request, tools);
    const auto notification = fixture.send(request, initialized);
    const auto stream = fixture.send(request, {});
    return hello.code == 200 && hello.content_type.startsWith("application/json") &&
           hello.json().value("result").toObject().value("protocolVersion") == "2025-11-25" &&
           methods.code == 200 && methods.json().value("result").toObject().contains("tools") &&
           notification.code == 202 && notification.bytes.isEmpty() && stream.code == 405 &&
           stream.allow == "POST" && fixture.send(no_version, tools).code == 400;
}
bool bounded_command(Fixture &fixture) {
    auto request = fixture.request();
    const QByteArray too_large(wire::McpDispatcher::maximum_frame_bytes + 1, ' ');
    if (fixture.send(request, too_large).code != 413)
        return false;
    const auto response = fixture.send(request, lock);
    return response.code == 200 && response.json().value("result").isObject() &&
           response.json().value("result").toObject().value("isError") != true && fixture.writes() == 1;
}
bool contract(bool network) {
    Fixture fixture(network);
    const bool passed =
        fixture.ready() && security_headers(fixture) && transport(fixture) && bounded_command(fixture);
    if (!passed)
        std::cerr << (network ? "HTTPS LAN" : "HTTP loopback") << " MCP contract failed\n";
    return passed;
}
} // namespace

int main(int argc, char **argv) {
    QCoreApplication process(argc, argv);
    const bool local = contract(false);
    const bool network = contract(true);
    const bool passed = local && network;
    if (!passed)
        std::cerr << "MCP Streamable HTTP contract failed\n";
    return passed ? 0 : 1;
}
