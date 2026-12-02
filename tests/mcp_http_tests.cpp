#include "adapters/remote_control/mcp_dispatcher.hpp"
#include "adapters/remote_control/mcp_http_server.hpp"
#include "adapters/remote_control/server_identity.hpp"
#include <QCoreApplication>
#include <QCryptographicHash>
#include <QEventLoop>
#include <QJsonArray>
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
constexpr auto reader_token = "test-mcp-reader-01234567890123456789-abcdefghijk";
constexpr auto initialize =
    R"({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"fixture","version":"1"}}})";
constexpr auto initialized = R"({"jsonrpc":"2.0","method":"notifications/initialized"})";
constexpr auto tools = R"({"jsonrpc":"2.0","id":2,"method":"tools/list"})";
constexpr auto lock =
    R"({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"redmibook_lock","arguments":{"operation_id":"6c98c281-d632-4d0e-bd11-b8dc544d8af8"}}})";
constexpr auto read_state =
    R"({"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"redmibook_status","arguments":{}}})";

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

std::string digest(const char *value) {
    return QCryptographicHash::hash(value, QCryptographicHash::Sha256).toHex().toStdString();
}
app::Policy test_policy(bool anonymous) {
    if (anonymous)
        return {.mcp = {.enabled = true, .read = true}, .home_assistant = {}};
    return {.mcp = {},
            .home_assistant = {},
            .mcp_tokens = {{"controller", "Controller", digest(token), {.enabled = true, .allow_lock = true}},
                           {"reader", "Reader", digest(reader_token), {.enabled = true, .read = true}}}};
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
    explicit Fixture(bool network, bool anonymous = false)
        : service_(std::make_shared<app::Service>(gateway_, test_policy(anonymous))), network_(network),
          anonymous_(anonymous) {
        if (!network_) {
            server_.listen_local(0, anonymous_);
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
    void revoke_controller() {
        auto policy = service_->policy();
        policy.mcp_tokens.erase(policy.mcp_tokens.begin());
        service_->set_policy(std::move(policy));
    }
    QNetworkRequest request() const;
    Reply send(const QNetworkRequest &request, QByteArrayView body);

  private:
    std::shared_ptr<Gateway> gateway_ = std::make_shared<Gateway>();
    std::shared_ptr<app::Service> service_;
    wire::McpDispatcher dispatcher_{service_};
    wire::McpHttpServer server_{dispatcher_, *service_};
    QNetworkAccessManager manager_;
    bool network_;
    bool anonymous_;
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
    if (!anonymous_)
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
bool read_only(Fixture &fixture, const QNetworkRequest &request) {
    const auto list = fixture.send(request, tools);
    const auto entries = list.json().value("result").toObject().value("tools").toArray();
    const auto read = fixture.send(request, read_state);
    const auto denied = fixture.send(request, lock);
    return list.code == 200 && entries.size() == 1 &&
           entries.first().toObject().value("name") == "redmibook_status" && read.code == 200 &&
           read.json().value("result").toObject().value("structuredContent").toObject().value("status") ==
               "confirmed" &&
           denied.code == 200 &&
           denied.json().value("result").toObject().value("structuredContent").toObject().value("status") ==
               "denied";
}
bool named_connections(Fixture &fixture) {
    auto unauthenticated = fixture.request();
    unauthenticated.setRawHeader("Authorization", {});
    auto reader = fixture.request();
    reader.setRawHeader("Authorization", QByteArray("Bearer ") + reader_token);
    if (fixture.send(unauthenticated, tools).code != 401 || !read_only(fixture, reader) ||
        fixture.writes() != 0 || !bounded_command(fixture))
        return false;
    fixture.revoke_controller();
    return fixture.send(fixture.request(), tools).code == 401 && read_only(fixture, reader) &&
           fixture.writes() == 1;
}
bool anonymous_connection() {
    Fixture fixture(false, true);
    if (!fixture.ready() || !read_only(fixture, fixture.request()) || fixture.writes() != 0)
        return false;
    auto request = fixture.request();
    request.setRawHeader("Origin", "http://localhost");
    if (fixture.send(request, tools).code != 403)
        return false;
    request = fixture.request();
    request.setRawHeader("Authorization", QByteArray("Bearer ") + token);
    return fixture.send(request, tools).code == 403;
}
bool contract(bool network) {
    Fixture fixture(network);
    const bool passed =
        fixture.ready() && security_headers(fixture) && transport(fixture) && named_connections(fixture);
    if (!passed)
        std::cerr << (network ? "HTTPS LAN" : "HTTP loopback") << " MCP contract failed\n";
    return passed;
}
} // namespace

int main(int argc, char **argv) {
    QCoreApplication process(argc, argv);
    const bool local = contract(false);
    const bool network = contract(true);
    const bool anonymous = anonymous_connection();
    const bool passed = local && network && anonymous;
    if (!passed)
        std::cerr << "MCP Streamable HTTP contract failed\n";
    return passed ? 0 : 1;
}
