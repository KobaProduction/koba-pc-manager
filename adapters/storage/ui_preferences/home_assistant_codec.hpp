#pragma once
#include "application/remote_control/connection_settings.hpp"
#include <QJsonArray>
#include <QJsonObject>
#include <optional>

namespace manager::adapters {
inline std::optional<int> decode_device_permissions(const QJsonValue &value) {
    return value.isUndefined() ? std::nullopt : std::optional(value.toInt(-1));
}
inline std::optional<application::remote_control::McpToken> decode_mcp_token(const QJsonObject &object) {
    const auto permissions = decode_device_permissions(object.value("device_permissions"));
    if (object.size() != 7 + permissions.has_value() ||
        !application::remote_control::valid_device_permissions(permissions) ||
        !object.value("id").isString() || !object.value("name").isString() ||
        !object.value("digest").isString() || !object.value("read").isBool() ||
        !object.value("control").isBool() || !object.value("allow_lock").isBool() ||
        !object.value("allow_shutdown").isBool())
        return std::nullopt;
    return application::remote_control::McpToken{
        .id = object.value("id").toString().toStdString(),
        .name = object.value("name").toString().toStdString(),
        .digest = object.value("digest").toString().toStdString(),
        .access = {.enabled = true,
                   .read = object.value("read").toBool(),
                   .control = object.value("control").toBool(),
                   .allow_lock = object.value("allow_lock").toBool(),
                   .allow_shutdown = object.value("allow_shutdown").toBool(),
                   .device_permissions = permissions}};
}

inline bool decode_mcp_tokens(application::remote_control::ConnectionSettings &settings,
                              const QJsonArray &tokens) {
    if (tokens.size() > static_cast<qsizetype>(application::remote_control::maximum_mcp_tokens))
        return false;
    for (const auto &entry : tokens) {
        auto token = decode_mcp_token(entry.toObject());
        if (!token)
            return false;
        settings.tokens.push_back(std::move(*token));
    }
    return true;
}
inline bool decode_mcp_access(application::remote_control::ConnectionSettings &settings,
                              const QJsonValue &anonymous, const QJsonArray &tokens) {
    using namespace application::remote_control;
    if (!anonymous.isUndefined()) {
        settings.anonymous = anonymous.toBool();
        if (!decode_mcp_tokens(settings, tokens))
            return false;
    } else if (!settings.token_digest.empty()) {
        settings.tokens.push_back(
            {"legacy",
             "Legacy connection",
             std::exchange(settings.token_digest, {}),
             {true, settings.read, settings.control, settings.control && settings.allow_lock,
              settings.control && settings.allow_shutdown}});
    } else if (settings.enabled) {
        return false;
    }
    return valid_mcp(settings);
}
inline std::optional<application::remote_control::ConnectionSettings>
decode_remote_connection(const QJsonObject &object, bool home_assistant) {
    const auto read = object.value("read");
    const auto lan = object.value("lan");
    const auto anonymous = object.value("anonymous");
    const auto tokens = object.value("tokens");
    const auto permissions = decode_device_permissions(object.value("device_permissions"));
    const bool mcp_access = !home_assistant && anonymous.isBool() && tokens.isArray();
    const auto fields = object.size() - !lan.isUndefined() - (mcp_access ? 2 : 0) - permissions.has_value();
    const bool legacy = home_assistant && read.isUndefined() && fields == 8;
    if ((!lan.isUndefined() && !lan.isBool()) ||
        (!mcp_access && (!anonymous.isUndefined() || !tokens.isUndefined())) ||
        (!legacy && (fields != 9 || !read.isBool())) || !object.value("enabled").isBool() ||
        !object.value("control").isBool() || !object.value("allow_lock").isBool() ||
        !object.value("allow_shutdown").isBool() || !object.value("port").isDouble() ||
        !object.value("certificate").isString() || !object.value("private_key").isString() ||
        !object.value("token_digest").isString())
        return std::nullopt;
    application::remote_control::ConnectionSettings settings{
        .enabled = object.value("enabled").toBool(),
        .control = object.value("control").toBool(),
        .allow_lock = object.value("allow_lock").toBool(),
        .allow_shutdown = object.value("allow_shutdown").toBool(),
        .port = object.value("port").toInt(-1),
        .certificate = object.value("certificate").toString().toStdString(),
        .private_key = object.value("private_key").toString().toStdString(),
        .token_digest = object.value("token_digest").toString().toStdString(),
        .read = legacy || read.toBool(),
        .lan = lan.toBool(),
        .device_permissions = permissions};
    const bool accepted =
        home_assistant ? valid(settings) : decode_mcp_access(settings, anonymous, tokens.toArray());
    return accepted ? std::optional(std::move(settings)) : std::nullopt;
}
} // namespace manager::adapters
