#pragma once
#include "application/remote_control/connection_settings.hpp"
#include <QJsonObject>
#include <optional>

namespace manager::adapters {
inline std::optional<application::remote_control::ConnectionSettings>
decode_remote_connection(const QJsonObject &object, bool home_assistant) {
    const auto read = object.value("read");
    const auto lan = object.value("lan");
    const auto fields = object.size() - (lan.isUndefined() ? 0 : 1);
    const bool legacy = home_assistant && read.isUndefined() && fields == 8;
    if ((!lan.isUndefined() && !lan.isBool()) || (home_assistant && lan.toBool()) ||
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
        .lan = lan.toBool()};
    if (home_assistant && settings.enabled && !settings.read)
        return std::nullopt;
    return valid(settings) ? std::optional(std::move(settings)) : std::nullopt;
}
} // namespace manager::adapters
