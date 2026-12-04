#include "adapters/remote_control/mcp_dispatcher.hpp"
#include "adapters/remote_control/json_codec.hpp"
#include "application/runtime/build_identity.hpp"
#include <QJsonArray>
#include <QJsonDocument>
#include <QPointer>
#include <QStringView>
#include <QUuid>
#include <algorithm>
#include <cmath>

namespace manager::adapters::remote_control {
namespace {
namespace app = application::remote_control;
using app::Capabilities;
using app::Grant;
using app::Status;
constexpr auto call_timeout = std::chrono::seconds(10);

enum class Argument : std::uint8_t { None, Percent, Muted, Profile, Scheme };
enum class Effect : std::uint8_t { Read, Set, Media, Lock, Shutdown };
struct Tool {
    QStringView name;
    QStringView description;
    QStringView action;
    bool Capabilities::*capability;
    Argument argument;
    Effect effect;
    Grant grant;
};
constexpr Tool tools[]{
    {u"koba_pc_status",
     u"Read the computer state and available hardware controls.",
     {},
     nullptr,
     Argument::None,
     Effect::Read,
     Grant::Read},
    {u"koba_pc_set_brightness", u"Set the display brightness percentage.", u"brightness.set",
     &Capabilities::brightness, Argument::Percent, Effect::Set, Grant::Brightness},
    {u"koba_pc_set_volume", u"Set the output volume percentage.", u"volume.set", &Capabilities::volume,
     Argument::Percent, Effect::Set, Grant::Volume},
    {u"koba_pc_set_mute", u"Set whether audio output is muted.", u"volume.mute", &Capabilities::mute,
     Argument::Muted, Effect::Set, Grant::Volume},
    {u"koba_pc_media_play", u"Start playback in the active media session.", u"media.play",
     &Capabilities::media_play, Argument::None, Effect::Media, Grant::Media},
    {u"koba_pc_media_pause", u"Pause the active media session.", u"media.pause", &Capabilities::media_pause,
     Argument::None, Effect::Media, Grant::Media},
    {u"koba_pc_media_next", u"Advance the active media session to the next track.", u"media.next",
     &Capabilities::media_next, Argument::None, Effect::Media, Grant::Media},
    {u"koba_pc_media_previous", u"Go to the previous track in the active media session.", u"media.previous",
     &Capabilities::media_previous, Argument::None, Effect::Media, Grant::Media},
    {u"koba_pc_set_firmware_profile", u"Set the computer firmware performance profile.",
     u"firmware_profile.set", &Capabilities::firmware_profile, Argument::Profile, Effect::Set,
     Grant::FirmwareProfile},
    {u"koba_pc_set_power_scheme", u"Set a power scheme by an ID from the computer's available schemes.",
     u"power_scheme.set", &Capabilities::power_scheme, Argument::Scheme, Effect::Set, Grant::PowerScheme},
    {u"koba_pc_lock", u"Lock the active user session. Sign in again on the computer to resume.",
     u"session.lock", &Capabilities::lock, Argument::None, Effect::Lock, Grant::Lock},
    {u"koba_pc_shutdown", u"Request an orderly shutdown of the computer.", u"system.shutdown",
     &Capabilities::shutdown, Argument::None, Effect::Shutdown, Grant::Shutdown}};

QJsonObject response(const QJsonValue &id, const QString &key, const QJsonObject &data) {
    return {{QStringLiteral("jsonrpc"), QStringLiteral("2.0")}, {QStringLiteral("id"), id}, {key, data}};
}
QJsonObject protocol_error(const QJsonValue &id, int code, const QString &message) {
    return response(id, QStringLiteral("error"),
                    {{QStringLiteral("code"), code}, {QStringLiteral("message"), message}});
}
QJsonObject invalid_parameters(const QJsonValue &id) {
    return protocol_error(id, -32602, QStringLiteral("Invalid params"));
}
QJsonObject tool_result(const QJsonValue &id, const QJsonObject &data, Status status) {
    const auto text = QString::fromUtf8(QJsonDocument(data).toJson(QJsonDocument::Compact));
    const QJsonArray content{
        QJsonObject{{QStringLiteral("type"), QStringLiteral("text")}, {QStringLiteral("text"), text}}};
    return response(id, QStringLiteral("result"),
                    {{QStringLiteral("content"), content},
                     {QStringLiteral("structuredContent"), data},
                     {QStringLiteral("isError"), status != Status::Confirmed && status != Status::Accepted}});
}
QJsonObject tool_failure(const QJsonValue &id, Status status, const QString &detail) {
    return tool_result(
        id, {{QStringLiteral("status"), status_name(status)}, {QStringLiteral("detail"), detail}}, status);
}
bool valid_id(const QJsonValue &id) {
    if (id.isString())
        return id.toString().size() <= 128;
    constexpr double exact_limit = 9007199254740991.0;
    const auto number = id.toDouble();
    return id.isDouble() && std::abs(number) <= exact_limit && std::trunc(number) == number;
}
bool allowed_keys(const QJsonObject &object, std::initializer_list<QStringView> keys) {
    for (auto it = object.constBegin(); it != object.constEnd(); ++it)
        if (std::ranges::find(keys, QStringView(it.key())) == keys.end())
            return false;
    return true;
}
bool optional_object(const QJsonObject &object, QStringView key) {
    const auto value = object.value(key);
    return value.isUndefined() || value.isObject();
}
bool request_valid(const QJsonObject &object) {
    const auto method = object.value(u"method");
    const auto id = object.value(u"id");
    return allowed_keys(object, {u"jsonrpc", u"id", u"method", u"params"}) &&
           object.value(u"jsonrpc").toString() == u"2.0" && method.isString() &&
           !method.toString().isEmpty() && method.toString().size() <= 128 &&
           optional_object(object, u"params") && (id.isUndefined() || valid_id(id));
}
bool bounded_text(const QJsonValue &value) {
    return value.isString() && !value.toString().isEmpty() && value.toString().size() <= 128;
}
bool initialize_valid(const QJsonObject &parameters) {
    const auto client = parameters.value(u"clientInfo").toObject();
    return allowed_keys(parameters, {u"protocolVersion", u"clientInfo", u"capabilities", u"_meta"}) &&
           bounded_text(parameters.value(u"protocolVersion")) && bounded_text(client.value(u"name")) &&
           bounded_text(client.value(u"version")) && parameters.value(u"capabilities").isObject();
}
QJsonObject initialize(const QJsonValue &id, const QJsonObject &parameters) {
    if (!initialize_valid(parameters))
        return invalid_parameters(id);
    const QJsonObject server{
        {QStringLiteral("name"), QStringLiteral("koba-pc-manager")},
        {QStringLiteral("version"), QString::fromUtf8(application::build_identity::version)}};
    const QJsonObject endpoints{
        {QStringLiteral("tools"), QJsonObject{{QStringLiteral("listChanged"), false}}}};
    return response(
        id, QStringLiteral("result"),
        {{QStringLiteral("protocolVersion"), QString::fromLatin1(McpDispatcher::protocol_version)},
         {QStringLiteral("capabilities"), endpoints},
         {QStringLiteral("serverInfo"), server}});
}
QString property_name(Argument argument) {
    switch (argument) {
    case Argument::Percent:
        return QStringLiteral("percent");
    case Argument::Muted:
        return QStringLiteral("muted");
    case Argument::Profile:
        return QStringLiteral("profile");
    case Argument::Scheme:
        return QStringLiteral("id");
    case Argument::None:
        return {};
    }
    return {};
}
QJsonObject property_schema(Argument argument, const Capabilities &capabilities) {
    if (argument == Argument::Percent)
        return {{QStringLiteral("type"), QStringLiteral("integer")},
                {QStringLiteral("minimum"), 0},
                {QStringLiteral("maximum"), 100}};
    if (argument == Argument::Muted)
        return {{QStringLiteral("type"), QStringLiteral("boolean")}};
    const QJsonArray options =
        argument == Argument::Profile
            ? QJsonArray{QStringLiteral("quiet"), QStringLiteral("balanced"), QStringLiteral("performance")}
            : capabilities_json(capabilities).value(u"power_schemes").toArray();
    return {{QStringLiteral("type"), QStringLiteral("string")}, {QStringLiteral("enum"), options}};
}
QJsonObject input_schema(const Tool &tool, const Capabilities &capabilities) {
    QJsonObject properties;
    QJsonArray required;
    if (tool.effect != Effect::Read) {
        const auto key = QStringLiteral("operation_id");
        properties.insert(
            key, QJsonObject{
                     {QStringLiteral("type"), QStringLiteral("string")},
                     {QStringLiteral("format"), QStringLiteral("uuid")},
                     {QStringLiteral("description"),
                      QStringLiteral(
                          "Generate one UUID before sending and reuse it for a retry of the same action.")}});
        required.append(key);
    }
    if (tool.argument != Argument::None) {
        const auto key = property_name(tool.argument);
        properties.insert(key, property_schema(tool.argument, capabilities));
        required.append(key);
    }
    return {{QStringLiteral("type"), QStringLiteral("object")},
            {QStringLiteral("additionalProperties"), false},
            {QStringLiteral("properties"), properties},
            {QStringLiteral("required"), required}};
}
QJsonObject describe(const Tool &tool, const Capabilities &capabilities) {
    const bool read_only = tool.effect == Effect::Read;
    const bool destructive = tool.effect == Effect::Lock || tool.effect == Effect::Shutdown;
    const QJsonObject annotations{{QStringLiteral("readOnlyHint"), read_only},
                                  {QStringLiteral("destructiveHint"), destructive},
                                  {QStringLiteral("idempotentHint"), read_only || tool.effect == Effect::Set},
                                  {QStringLiteral("openWorldHint"), false}};
    return {{QStringLiteral("name"), tool.name.toString()},
            {QStringLiteral("description"), tool.description.toString()},
            {QStringLiteral("inputSchema"), input_schema(tool, capabilities)},
            {QStringLiteral("annotations"), annotations}};
}
Status availability(const Tool &tool, const app::Access &access, const Capabilities &capabilities) {
    if (!access.allows(tool.grant))
        return Status::Denied;
    if (tool.effect == Effect::Read)
        return Status::Confirmed;
    if (capabilities.status != Status::Confirmed)
        return capabilities.status;
    return capabilities.*(tool.capability) ? Status::Confirmed : Status::Unsupported;
}
QJsonObject list_tools(const QJsonValue &id, const app::Service &service, const app::Caller &caller) {
    const auto access = service.access(caller);
    const auto capabilities = service.capabilities(caller);
    QJsonArray listed;
    for (const auto &tool : tools)
        if (availability(tool, access, capabilities) == Status::Confirmed)
            listed.append(describe(tool, capabilities));
    return response(id, QStringLiteral("result"), {{QStringLiteral("tools"), listed}});
}
QJsonObject read_state(const QJsonValue &id, const app::Service &service, const app::Caller &caller) {
    const auto state = service.read(caller);
    return tool_result(id,
                       {{QStringLiteral("status"), status_name(state.status)},
                        {QStringLiteral("snapshot"), snapshot_json(state.snapshot)},
                        {QStringLiteral("capabilities"), capabilities_json(state.capabilities)}},
                       state.status);
}
QString operation_id(const QJsonValue &value) {
    const auto candidate = value.toString();
    if (candidate.size() != 36)
        return {};
    const auto uuid = QUuid::fromString(candidate);
    if (uuid.isNull())
        return {};
    const auto canonical = uuid.toString(QUuid::WithoutBraces);
    return candidate.toLower() == canonical ? canonical : QString{};
}
const Tool *parse_tool(const QJsonObject &params) {
    if (!allowed_keys(params, {u"name", u"arguments", u"_meta"}) || !optional_object(params, u"arguments"))
        return nullptr;
    auto name = params.value(u"name").toString();
    constexpr QStringView legacy_prefix(u"redmibook_");
    if (name.startsWith(legacy_prefix))
        name.replace(0, legacy_prefix.size(), QStringLiteral("koba_pc_"));
    const auto it = std::ranges::find(tools, QStringView(name), &Tool::name);
    return it == std::end(tools) ? nullptr : it;
}
QJsonObject immutable_response(const QString &method, const QJsonValue &id, const QJsonObject &params,
                               const app::Service &service, const app::Caller &caller) {
    if (method == u"initialize")
        return initialize(id, params);
    if (method != u"ping" && method != u"tools/list")
        return protocol_error(id, -32601, QStringLiteral("Method not found"));
    if (!allowed_keys(params, {u"_meta"}))
        return invalid_parameters(id);
    return method == u"ping" ? response(id, QStringLiteral("result"), {}) : list_tools(id, service, caller);
}
bool response_valid(const QJsonObject &object) {
    if (object.value(u"jsonrpc").toString() != u"2.0" || !valid_id(object.value(u"id")))
        return false;
    if (object.value(u"result").isObject())
        return object.size() == 3;
    const auto error = object.value(u"error").toObject();
    return object.size() == 3 && error.value(u"code").isDouble() && valid_id(error.value(u"code")) &&
           error.value(u"message").isString();
}
bool message_valid(const QJsonValue &value) {
    if (!value.isObject())
        return false;
    const auto message = value.toObject();
    return message.contains(u"method") ? request_valid(message) : response_valid(message);
}
std::optional<QJsonObject> decode(QByteArrayView frame, QJsonObject &error) {
    if (frame.size() > McpDispatcher::maximum_frame_bytes) {
        error = protocol_error(QJsonValue::Null, -32600, QStringLiteral("Request exceeds frame limit"));
        return std::nullopt;
    }
    QJsonParseError parse{};
    const auto value = QJsonValue::fromJson(frame, &parse);
    if (parse.error != QJsonParseError::NoError) {
        error = protocol_error(QJsonValue::Null, -32700, QStringLiteral("Parse error"));
        return std::nullopt;
    }
    if (!message_valid(value)) {
        error = protocol_error(QJsonValue::Null, -32600, QStringLiteral("Invalid Request"));
        return std::nullopt;
    }
    return value.toObject();
}
} // namespace

McpDispatcher::McpDispatcher(std::shared_ptr<app::Service> service, QObject *parent)
    : QObject(parent), service_(std::move(service)) {
    expiry_.setSingleShot(true);
    expiry_.setTimerType(Qt::PreciseTimer);
    connect(&expiry_, &QTimer::timeout, this, [this] { service_->expire(std::chrono::steady_clock::now()); });
}
void McpDispatcher::handle(QByteArrayView frame, Reply reply, const Caller &caller) {
    if (!reply)
        return;
    QJsonObject error;
    if (const auto request = decode(frame, error))
        dispatch(*request, std::move(reply), caller);
    else
        reply(std::move(error));
}
void McpDispatcher::dispatch(const QJsonObject &request, Reply reply, const Caller &caller) {
    const auto id = request.value(u"id");
    if (id.isUndefined() || !request.contains(u"method")) {
        reply(std::nullopt);
        return;
    }
    const auto method = request.value(u"method").toString();
    const auto params = request.value(u"params").toObject();
    if (!optional_object(params, u"_meta"))
        reply(invalid_parameters(id));
    else if (method == u"tools/call")
        invoke(id, params, std::move(reply), caller);
    else
        reply(immutable_response(method, id, params, *service_, caller));
}
void McpDispatcher::invoke(const QJsonValue &id, const QJsonObject &parameters, Reply reply,
                           const Caller &caller) {
    const auto *tool = parse_tool(parameters);
    if (!tool) {
        reply(invalid_parameters(id));
        return;
    }
    const auto status = availability(*tool, service_->access(caller), service_->capabilities(caller));
    if (status != Status::Confirmed) {
        reply(tool_failure(id, status, QStringLiteral("Tool is not available with this connection.")));
        return;
    }
    auto arguments = parameters.value(u"arguments").toObject();
    if (tool->effect == Effect::Read) {
        reply(arguments.isEmpty() ? read_state(id, *service_, caller) : invalid_parameters(id));
        return;
    }
    invoke_command(id, tool->action, std::move(arguments), std::move(reply), caller);
}
void McpDispatcher::invoke_command(const QJsonValue &id, QStringView action, QJsonObject arguments,
                                   Reply reply, const Caller &caller) {
    const auto operation = operation_id(arguments.take(QStringLiteral("operation_id")));
    const auto command = command_from_json(
        {{QStringLiteral("action"), action.toString()}, {QStringLiteral("parameters"), arguments}});
    if (operation.isEmpty() || !command) {
        reply(tool_failure(id, Status::InvalidRequest,
                           QStringLiteral("Arguments must match the tool's input schema.")));
        return;
    }
    submit(id, operation.toStdString(), *command, std::move(reply), caller);
}
void McpDispatcher::submit(QJsonValue id, std::string operation, app::Command command, Reply reply,
                           const Caller &caller) {
    const auto deadline = std::chrono::steady_clock::now() + call_timeout;
    const bool owns_timer = !expiry_.isActive();
    if (owns_timer)
        expiry_.start(std::chrono::duration_cast<std::chrono::milliseconds>(call_timeout));
    const QPointer<McpDispatcher> owner(this);
    service_->submit(
        caller, std::move(operation), std::move(command), deadline,
        [owner, owns_timer, id = std::move(id), reply = std::move(reply)](const app::Result &result) {
            if (!owner)
                return;
            if (owns_timer)
                owner->expiry_.stop();
            reply(tool_result(id, result_json(result), result.status));
        });
}
} // namespace manager::adapters::remote_control
