#include "adapters/remote_control/mcp_http_server.hpp"
#include "adapters/remote_control/mcp_dispatcher.hpp"
#include <QCryptographicHash>
#include <QJsonDocument>
#include <QMetaObject>
#include <QSslKey>
#include <QThread>
#include <algorithm>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <httplib.h>
#include <mutex>
#include <thread>
#include <utility>

namespace manager::adapters::remote_control {
namespace {
namespace app = application::remote_control;
using namespace std::chrono_literals;
using Clock = std::chrono::steady_clock;
using Handler = httplib::Server::HandlerResponse;
constexpr auto response_timeout = 12s;
constexpr auto worker_count = 4;
constexpr auto queued_connections = 8;
constexpr auto endpoint = "/mcp";
constexpr auto caller_key = "mcp-caller";

QByteArrayView bytes(const std::string &value) {
    return {value.data(), static_cast<qsizetype>(value.size())};
}
bool valid_token(QByteArrayView token) {
    return token.size() >= 32 && token.size() <= 128 &&
           std::ranges::all_of(token, [](char character) { return character >= '!' && character <= '~'; });
}
std::string bearer_digest(const httplib::Request &request) {
    const auto authorization = request.get_header_value("Authorization");
    const auto value = bytes(authorization);
    if (request.get_header_value_count("Authorization") != 1 || value.size() <= 7 ||
        value.first(7).compare("Bearer ", Qt::CaseInsensitive) != 0)
        return {};
    const auto token = value.sliced(7);
    return valid_token(token)
               ? QCryptographicHash::hash(token, QCryptographicHash::Sha256).toHex().toStdString()
               : std::string{};
}
bool acceptable_item(const QByteArray &value, QByteArrayView expected) {
    const auto fields = value.split(';');
    if (fields.first().trimmed().compare(expected, Qt::CaseInsensitive) != 0 || fields.size() > 2)
        return false;
    if (fields.size() == 1)
        return true;
    const auto quality = fields.last().trimmed().split('=');
    if (quality.size() != 2 || quality.first().trimmed().compare("q", Qt::CaseInsensitive) != 0)
        return false;
    bool valid{};
    const auto number = quality.last().trimmed().toDouble(&valid);
    return valid && number > 0.0 && number <= 1.0;
}
bool acceptable(const httplib::Request &request) {
    const auto count = request.get_header_value_count("Accept");
    bool json{}, stream{};
    for (std::size_t index = 0; index < count; ++index) {
        const auto values =
            QByteArray::fromStdString(request.get_header_value("Accept", "", index)).split(',');
        for (const auto &item : values) {
            json = json || acceptable_item(item, "application/json");
            stream = stream || acceptable_item(item, "text/event-stream");
        }
    }
    return json && stream;
}
bool json_content_type(const httplib::Request &request) {
    if (request.get_header_value_count("Content-Type") != 1 || request.has_header("Content-Encoding"))
        return false;
    const auto value = QByteArray::fromStdString(request.get_header_value("Content-Type")).split(';');
    if (value.first().trimmed().compare("application/json", Qt::CaseInsensitive) != 0)
        return false;
    return value.size() == 1 ||
           (value.size() == 2 && value.last().trimmed().compare("charset=utf-8", Qt::CaseInsensitive) == 0);
}
bool initial_request(const httplib::Request &request) {
    const auto document = QJsonDocument::fromJson(QByteArray::fromStdString(request.body));
    return document.isObject() && document.object().value("method") == "initialize";
}
bool supported_protocol(const httplib::Request &request) {
    const auto count = request.get_header_value_count("MCP-Protocol-Version");
    if (count == 0)
        return initial_request(request);
    return count == 1 && request.get_header_value("MCP-Protocol-Version") == McpDispatcher::protocol_version;
}
Handler deny(httplib::Response &response, int status) {
    response.status = status;
    return Handler::Handled;
}
struct HostPolicy {
    std::string port_suffix;
    std::vector<std::string> network_hosts;
    bool anonymous{};
};

bool valid_host(const httplib::Request &request, const HostPolicy &policy) {
    if (request.get_header_value_count("Host") != 1)
        return false;
    const auto host = request.get_header_value("Host");
    if (policy.network_hosts.empty())
        return host == "127.0.0.1" + policy.port_suffix || host == "localhost" + policy.port_suffix;
    return std::ranges::find(policy.network_hosts, request.local_addr) != policy.network_hosts.end() &&
           host == request.local_addr + policy.port_suffix;
}
struct ReplyResult {
    int status{504};
    std::optional<QJsonObject> body;
};
class Pending final {
  public:
    bool waiting() const;
    void complete(std::optional<QJsonObject> frame);
    void cancel();
    ReplyResult wait();

  private:
    const Clock::time_point deadline_ = Clock::now() + response_timeout;
    mutable std::mutex mutex_;
    std::condition_variable changed_;
    std::optional<ReplyResult> result_;
    void finish(ReplyResult result);
};
bool Pending::waiting() const {
    const std::lock_guard lock(mutex_);
    return !result_ && Clock::now() < deadline_;
}
void Pending::complete(std::optional<QJsonObject> frame) {
    finish({frame ? 200 : 202, std::move(frame)});
}
void Pending::cancel() {
    finish({503, {}});
}
void Pending::finish(ReplyResult result) {
    {
        const std::lock_guard lock(mutex_);
        if (result_ || Clock::now() >= deadline_)
            return;
        result_ = std::move(result);
    }
    changed_.notify_one();
}
ReplyResult Pending::wait() {
    std::unique_lock lock(mutex_);
    changed_.wait_until(lock, deadline_, [this] { return result_.has_value(); });
    return std::move(result_).value_or(ReplyResult{});
}

class Forwarder final {
  public:
    Forwarder(McpDispatcher &dispatcher, app::Service &service)
        : dispatcher_(&dispatcher), service_(service) {}
    bool enabled(const app::Caller &caller) const;
    bool post(QByteArray body, const std::shared_ptr<Pending> &pending, app::Caller caller);
    void close();

  private:
    mutable std::mutex mutex_;
    // Closing on the event thread excludes HTTP access to both runtime dependencies.
    McpDispatcher *dispatcher_;
    app::Service &service_;
    std::vector<std::weak_ptr<Pending>> pending_;
};
bool Forwarder::enabled(const app::Caller &caller) const {
    const std::lock_guard lock(mutex_);
    return dispatcher_ && service_.access(caller).enabled;
}
bool Forwarder::post(QByteArray body, const std::shared_ptr<Pending> &pending, app::Caller caller) {
    const std::lock_guard lock(mutex_);
    std::erase_if(pending_, [](const auto &item) { return item.expired(); });
    if (!dispatcher_ || pending_.size() >= worker_count)
        return false;
    auto *dispatcher = dispatcher_;
    const auto queued = QMetaObject::invokeMethod(
        dispatcher,
        [dispatcher, body = std::move(body), pending, caller = std::move(caller)] {
            if (pending->waiting())
                dispatcher->handle(
                    body,
                    [pending](std::optional<QJsonObject> frame) { pending->complete(std::move(frame)); },
                    caller);
        },
        Qt::QueuedConnection);
    if (queued)
        pending_.emplace_back(pending);
    return queued;
}
void Forwarder::close() {
    const std::lock_guard lock(mutex_);
    dispatcher_ = nullptr;
    for (const auto &item : pending_)
        if (const auto pending = item.lock())
            pending->cancel();
    pending_.clear();
}

bool identify(const httplib::Request &request, httplib::Response &response, const Forwarder &forwarder,
              bool anonymous) {
    app::Caller caller{app::Origin::Mcp};
    if (anonymous) {
        if (request.remote_addr != "127.0.0.1" || request.has_header("Authorization") ||
            !forwarder.enabled(caller)) {
            response.status = 403;
            return false;
        }
    } else {
        caller.digest = bearer_digest(request);
        if (caller.digest.empty() || !forwarder.enabled(caller)) {
            response.set_header("WWW-Authenticate", "Bearer realm=\"RedmiBook Manager\"");
            response.status = 401;
            return false;
        }
    }
    response.user_data.set(caller_key, std::move(caller));
    return true;
}
Handler authorize_request(const httplib::Request &request, httplib::Response &response,
                          const Forwarder &forwarder, const HostPolicy &policy) {
    response.set_header("Cache-Control", "no-store");
    if (request.has_header("Origin") || !valid_host(request, policy))
        return deny(response, 403);
    if (request.target != endpoint)
        return deny(response, 404);
    if (!identify(request, response, forwarder, policy.anonymous))
        return Handler::Handled;
    if (request.method != "POST") {
        response.set_header("Allow", "POST");
        return deny(response, 405);
    }
    if (!json_content_type(request))
        return deny(response, 415);
    return acceptable(request) ? Handler::Unhandled : deny(response, 406);
}
void post(const httplib::Request &request, httplib::Response &response, Forwarder &forwarder) {
    const auto *caller = response.user_data.get<app::Caller>(caller_key);
    if (!caller) {
        response.status = 403;
        return;
    }
    if (!supported_protocol(request)) {
        response.status = 400;
        return;
    }
    const auto pending = std::make_shared<Pending>();
    if (!forwarder.post(QByteArray::fromStdString(request.body), pending, *caller)) {
        response.status = 503;
        return;
    }
    const auto result = pending->wait();
    response.status = result.status;
    if (result.body)
        response.set_content(QJsonDocument(*result.body).toJson(QJsonDocument::Compact).toStdString(),
                             "application/json");
}
void configure_listener(httplib::Server &server, const std::shared_ptr<Forwarder> &forwarder,
                        HostPolicy policy) {
    server.new_task_queue = [] { return new httplib::ThreadPool(worker_count, 0, queued_connections); };
    server.set_keep_alive_max_count(1);
    server.set_read_timeout(5, 0);
    server.set_write_timeout(5, 0);
    server.set_payload_max_length(McpDispatcher::maximum_frame_bytes);
    server.set_pre_routing_handler([forwarder, policy = std::move(policy)](const httplib::Request &request,
                                                                           httplib::Response &response) {
        return authorize_request(request, response, *forwarder, policy);
    });
    server.Post(endpoint, [forwarder](const httplib::Request &request, httplib::Response &response) {
        post(request, response, *forwarder);
    });
}
std::unique_ptr<httplib::Server> make_tls_listener(const QSslConfiguration &tls) {
    const auto certificate = tls.localCertificate().toPem();
    const auto key = tls.privateKey().toPem();
    if (certificate.isEmpty() || key.isEmpty())
        return {};
    return std::make_unique<httplib::SSLServer>(httplib::SSLServer::PemMemory{
        certificate.constData(), static_cast<std::size_t>(certificate.size()), key.constData(),
        static_cast<std::size_t>(key.size()), nullptr, 0, nullptr});
}

struct HttpWorker {
    std::unique_ptr<httplib::Server> listener;
    std::atomic_bool running{true};

    explicit HttpWorker(std::unique_ptr<httplib::Server> server) : listener(std::move(server)) {}
    void run() {
        try {
            listener->listen_after_bind();
        } catch (const std::exception &) {
            listener->stop();
        }
        running = false;
    }
};
bool start_listener(const std::shared_ptr<HttpWorker> &worker) {
    try {
        std::thread([worker] { worker->run(); }).detach();
    } catch (const std::system_error &) {
        return false;
    }
    return true;
}
} // namespace

struct McpHttpServer::State {
    McpDispatcher &dispatcher;
    app::Service &service;
    std::shared_ptr<HttpWorker> worker;
    std::shared_ptr<Forwarder> forwarder;
    quint16 port{};
    QString error;
    bool open(std::unique_ptr<httplib::Server> server, quint16 requested,
              const std::vector<std::string> &hosts, bool anonymous = false);
    bool launch(std::unique_ptr<httplib::Server> server, std::shared_ptr<Forwarder> route, quint16 assigned);
};
bool McpHttpServer::State::open(std::unique_ptr<httplib::Server> server, quint16 requested,
                                const std::vector<std::string> &hosts, bool anonymous) {
    if (!server || !server->is_valid() || (anonymous && !hosts.empty()) ||
        QThread::currentThread() != dispatcher.thread()) {
        error = QStringLiteral("Invalid MCP server configuration");
        return false;
    }
    const auto host = hosts.empty() ? "127.0.0.1" : "0.0.0.0";
    const auto assigned = requested == 0 ? server->bind_to_any_port(host)
                                         : (server->bind_to_port(host, requested) ? requested : 0);
    if (assigned <= 0) {
        error = QStringLiteral("Could not bind MCP endpoint");
        return false;
    }
    const auto assigned_port = static_cast<quint16>(assigned);
    auto route = std::make_shared<Forwarder>(dispatcher, service);
    configure_listener(*server, route, {':' + std::to_string(assigned_port), hosts, anonymous});
    return launch(std::move(server), std::move(route), assigned_port);
}
bool McpHttpServer::State::launch(std::unique_ptr<httplib::Server> server, std::shared_ptr<Forwarder> route,
                                  quint16 assigned) {
    auto candidate = std::make_shared<HttpWorker>(std::move(server));
    if (!start_listener(candidate)) {
        candidate->listener->stop();
        error = QStringLiteral("Could not start MCP endpoint");
        return false;
    }
    worker = std::move(candidate);
    forwarder = std::move(route);
    port = assigned;
    error.clear();
    return true;
}
McpHttpServer::McpHttpServer(McpDispatcher &dispatcher, app::Service &service, QObject *parent)
    : QObject(parent), state_(std::make_unique<State>(State{dispatcher, service, {}, {}, {}, {}})) {}
McpHttpServer::~McpHttpServer() {
    close();
}
bool McpHttpServer::listen_local(quint16 port, bool anonymous) {
    close();
    return state_->open(std::make_unique<httplib::Server>(), port, {}, anonymous);
}
bool McpHttpServer::listen_lan(quint16 port, const QSslConfiguration &tls,
                               const std::vector<std::string> &hosts) {
    close();
    if (hosts.empty()) {
        state_->error = QStringLiteral("No network addresses for MCP");
        return false;
    }
    return state_->open(make_tls_listener(tls), port, hosts);
}
void McpHttpServer::close() {
    if (state_->forwarder)
        state_->forwarder->close();
    if (state_->worker)
        state_->worker->listener->stop();
    state_->forwarder.reset();
    state_->worker.reset();
    state_->port = 0;
}
bool McpHttpServer::is_listening() const {
    return state_->worker && state_->worker->running.load();
}
quint16 McpHttpServer::port() const {
    return is_listening() ? state_->port : 0;
}
QString McpHttpServer::error_string() const {
    return state_->error;
}
} // namespace manager::adapters::remote_control
