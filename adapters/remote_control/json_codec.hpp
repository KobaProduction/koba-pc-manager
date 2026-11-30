#pragma once
#include "application/remote_control/model.hpp"
#include <QJsonObject>
#include <QString>
#include <optional>

namespace manager::adapters::remote_control {
// Syntax only. Authentication, grants, capabilities and deadlines belong to the authority.
std::optional<application::remote_control::Command> command_from_json(const QJsonObject &object);
QString status_name(application::remote_control::Status status);
QJsonObject result_json(const application::remote_control::Result &result);
QJsonObject access_json(const application::remote_control::Access &access);
QJsonObject capabilities_json(const application::remote_control::Capabilities &capabilities);
QJsonObject snapshot_json(const application::remote_control::Snapshot &snapshot);
} // namespace manager::adapters::remote_control
