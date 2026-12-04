#include "adapters/remote_control/mcp_dispatcher.hpp"
#include <QCoreApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <cstdlib>
#include <iostream>

namespace {
namespace app = manager::application::remote_control;
using manager::adapters::remote_control::McpDispatcher;
const auto uuid = QStringLiteral("6c98c281-d632-4d0e-bd11-b8dc544d8af8");

void require(bool passed, const char *message) {
    if (!passed) {
        std::cerr << message << '\n';
        std::exit(1);
    }
}
class Gateway final : public app::GatewayPort {
  public:
    int locks{};
    int shutdowns{};
    app::Completion pending;
    bool defer{};
    bool audio_supported{};
    app::Capabilities capabilities() const override {
        app::Capabilities value;
        value.status = app::Status::Confirmed;
        value.lock = value.shutdown = value.brightness = true;
        value.volume = value.mute = value.media_next = audio_supported;
        return value;
    }
    app::Snapshot snapshot() const override {
        app::Snapshot value;
        value.status = app::Status::Confirmed;
        value.battery_percent = {82.0, app::ObservationStatus::Known, 20};
        return value;
    }
    bool execute(app::Command command, app::TimePoint, app::Completion complete,
                 app::DispatchGuard guard) override {
        if (!guard()) {
            complete({app::Status::Denied, {}, {}});
            return true;
        }
        locks += std::holds_alternative<app::LockSession>(command);
        shutdowns += std::holds_alternative<app::Shutdown>(command);
        if (defer)
            pending = std::move(complete);
        else
            complete({app::Status::Accepted, {}, {}});
        return true;
    }
};
struct Setup {
    std::shared_ptr<Gateway> gateway{std::make_shared<Gateway>()};
    std::shared_ptr<app::Service> service{std::make_shared<app::Service>(gateway)};
    McpDispatcher dispatcher{service};
};
app::Policy mcp_policy(app::Access access) {
    return {.mcp = access, .home_assistant = {}};
}
std::optional<QJsonObject> exchange(McpDispatcher &dispatcher, QByteArrayView bytes) {
    bool replied = false;
    std::optional<QJsonObject> response;
    dispatcher.handle(bytes, [&](std::optional<QJsonObject> value) {
        require(!replied, "Duplicate JSON-RPC response");
        replied = true;
        response = std::move(value);
    });
    require(replied, "Expected synchronous reply from fake gateway");
    return response;
}
QJsonObject request(McpDispatcher &dispatcher, QByteArrayView bytes) {
    const auto response = exchange(dispatcher, bytes);
    require(response.has_value(), "Expected JSON-RPC object");
    return response.value_or(QJsonObject{});
}
QJsonObject tool_call(McpDispatcher &dispatcher, const QString &name, const QJsonObject &arguments,
                      const QJsonValue &rpc_id = QStringLiteral("rpc-id")) {
    const QJsonObject params{{QStringLiteral("name"), name}, {QStringLiteral("arguments"), arguments}};
    const QJsonObject frame{{QStringLiteral("jsonrpc"), QStringLiteral("2.0")},
                            {QStringLiteral("id"), rpc_id},
                            {QStringLiteral("method"), QStringLiteral("tools/call")},
                            {QStringLiteral("params"), params}};
    const auto bytes = QJsonDocument(frame).toJson(QJsonDocument::Compact);
    return request(dispatcher, bytes);
}
QJsonObject payload(const QJsonObject &response) {
    return response.value(u"result").toObject().value(u"structuredContent").toObject();
}
int error_code(const QJsonObject &response) {
    return response.value(u"error").toObject().value(u"code").toInt();
}
QJsonObject listing(McpDispatcher &dispatcher, QStringView name) {
    const auto response = request(dispatcher, R"({"jsonrpc":"2.0","id":1,"method":"tools/list"})");
    const auto items = response.value(u"result").toObject().value(u"tools").toArray();
    for (const auto &item : items) {
        const auto tool = item.toObject();
        if (tool.value(u"name").toString() == name)
            return tool;
    }
    return {};
}
void initialize_and_notifications() {
    Setup fixture;
    const auto initialization = request(
        fixture.dispatcher,
        R"({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}})");
    const auto result = initialization.value(u"result").toObject();
    require(initialization.value(u"id").toInt() == 1 &&
                result.value(u"protocolVersion").toString() == u"2025-11-25",
            "Negotiate the supported 2025-11-25 version");
    require(result.value(u"capabilities").toObject().contains(u"tools"), "Declare tools capability");
    require(result.value(u"serverInfo").toObject().value(u"name").toString() == u"koba-pc-manager",
            "Advertise the canonical Koba PC Manager server name");
    require(
        error_code(request(
            fixture.dispatcher,
            R"({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-11-25"}})")) ==
            -32602,
        "Initialize requires capabilities and client identity");
    require(!exchange(fixture.dispatcher, R"({"jsonrpc":"2.0","method":"notifications/initialized"})"),
            "Initialized notification has no JSON reply");
    require(!exchange(fixture.dispatcher, R"({"jsonrpc":"2.0","id":4,"result":{}})"),
            "Client response has no further JSON reply");
    require(request(fixture.dispatcher, R"({"jsonrpc":"2.0","id":"ping","method":"ping"})")
                .value(u"result")
                .isObject(),
            "Ping returns a result");
}
void controls_and_telemetry_are_separate() {
    Setup fixture;
    require(listing(fixture.dispatcher, u"koba_pc_lock").isEmpty(), "Default policy hides controls");
    fixture.service->set_policy(mcp_policy({.enabled = true, .control = true, .allow_lock = true}));
    const auto lock = listing(fixture.dispatcher, u"koba_pc_lock");
    require(lock.value(u"annotations").toObject().value(u"destructiveHint").toBool(),
            "Lock is marked disruptive");
    require(!listing(fixture.dispatcher, u"koba_pc_set_brightness").isEmpty(),
            "Control-only discovers brightness");
    require(listing(fixture.dispatcher, u"koba_pc_set_volume").isEmpty(), "Unsupported hardware is omitted");
    require(listing(fixture.dispatcher, u"koba_pc_shutdown").isEmpty(),
            "Lock grant does not disclose shutdown");
    require(listing(fixture.dispatcher, u"koba_pc_status").isEmpty(), "Control-only cannot discover status");
    const auto denied = tool_call(fixture.dispatcher, QStringLiteral("koba_pc_status"), {});
    require(payload(denied).value(u"status").toString() == u"denied" &&
                !payload(denied).contains(u"snapshot"),
            "Control-only status call cannot leak telemetry");
    fixture.service->set_policy(mcp_policy({.enabled = true, .read = true}));
    const auto status = tool_call(fixture.dispatcher, QStringLiteral("koba_pc_status"), {});
    require(payload(status).value(u"snapshot").toObject().value(u"battery_percent").toDouble() == 82.0,
            "Read access returns structured telemetry");
}
void mutating_request_replay() {
    Setup fixture;
    fixture.service->set_policy(mcp_policy({.enabled = true, .control = true, .allow_lock = true}));
    const QJsonObject arguments{{QStringLiteral("operation_id"), uuid}};
    const auto locked = tool_call(fixture.dispatcher, QStringLiteral("koba_pc_lock"), arguments);
    require(payload(locked).value(u"status").toString() == u"accepted" && fixture.gateway->locks == 1,
            "Lock dispatches once and reports accepted");
    const auto duplicate = tool_call(fixture.dispatcher, QStringLiteral("redmibook_lock"), arguments, 22);
    require(duplicate.value(u"result").toObject().value(u"isError").toBool() && fixture.gateway->locks == 1,
            "Same operation id must not dispatch through a new JSON-RPC id");
    const auto denied = tool_call(fixture.dispatcher, QStringLiteral("koba_pc_shutdown"), arguments);
    require(payload(denied).value(u"status").toString() == u"denied" && fixture.gateway->shutdowns == 0,
            "A direct shutdown request still requires its own grant");
    require(error_code(tool_call(fixture.dispatcher, QStringLiteral("koba_pc_unlock"), arguments)) == -32602,
            "No remote unlock exists");
}
void invalid_input_never_dispatches() {
    Setup fixture;
    fixture.service->set_policy(mcp_policy({.enabled = true, .control = true, .allow_lock = true}));
    require(error_code(request(fixture.dispatcher, "{")) == -32700, "Distinguish parse error");
    require(error_code(request(fixture.dispatcher, "true")) == -32600, "Reject non-object JSON-RPC frame");
    require(error_code(request(fixture.dispatcher, R"({"jsonrpc":"2.0","id":null,"method":"ping"})")) ==
                -32600,
            "MCP request id cannot be null");
    require(error_code(request(fixture.dispatcher, R"({"jsonrpc":"2.0","id":1,"method":"unknown"})")) ==
                -32601,
            "Unknown RPC method result");
    require(
        !exchange(
            fixture.dispatcher,
            R"({"jsonrpc":"2.0","method":"tools/call","params":{"name":"koba_pc_lock","arguments":{"operation_id":"6c98c281-d632-4d0e-bd11-b8dc544d8af8"}}})"),
        "Notifications do not execute commands or return replies");
    const auto invalid = tool_call(fixture.dispatcher, QStringLiteral("koba_pc_lock"), {});
    require(payload(invalid).value(u"status").toString() == u"invalid_request" && fixture.gateway->locks == 0,
            "Mutating calls require a valid operation id");
}
void scoped_tools() {
    Setup fixture;
    fixture.gateway->audio_supported = true;
    fixture.service->set_policy(
        mcp_policy({.enabled = true, .device_permissions = app::device_permission(app::Grant::Media)}));
    require(!listing(fixture.dispatcher, u"koba_pc_media_next").isEmpty() &&
                listing(fixture.dispatcher, u"koba_pc_set_volume").isEmpty() &&
                listing(fixture.dispatcher, u"koba_pc_set_mute").isEmpty() &&
                listing(fixture.dispatcher, u"koba_pc_status").isEmpty(),
            "Playback-only MCP connection lists playback tools and no volume or read tools");
    const QJsonObject arguments{{"operation_id", uuid}, {"percent", 20}};
    require(payload(tool_call(fixture.dispatcher, QStringLiteral("koba_pc_set_volume"), arguments))
                    .value(u"status")
                    .toString() == u"denied",
            "Calling a hidden volume tool is denied");
}
void destroyed_dispatcher_releases_reply() {
    auto gateway = std::make_shared<Gateway>();
    gateway->defer = true;
    const auto policy = mcp_policy({.enabled = true, .control = true, .allow_lock = true});
    auto service = std::make_shared<app::Service>(gateway, policy);
    auto dispatcher = std::make_unique<McpDispatcher>(service);
    bool replied = false;
    dispatcher->handle(
        R"({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"koba_pc_lock","arguments":{"operation_id":"6c98c281-d632-4d0e-bd11-b8dc544d8af8"}}})",
        [&](const std::optional<QJsonObject> &) { replied = true; });
    require(!replied && gateway->pending, "Wait for native completion");
    dispatcher.reset();
    auto complete = std::move(gateway->pending);
    complete({app::Status::Accepted, {}, {}});
    require(!replied, "Completion after transport destruction suppresses reply");
}
} // namespace

int main(int argc, char *argv[]) {
    const QCoreApplication application(argc, argv);
    initialize_and_notifications();
    controls_and_telemetry_are_separate();
    mutating_request_replay();
    invalid_input_never_dispatches();
    scoped_tools();
    destroyed_dispatcher_releases_reply();
}
