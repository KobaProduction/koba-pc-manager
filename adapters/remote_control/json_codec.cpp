#include "adapters/remote_control/json_codec.hpp"
#include <QJsonArray>
#include <cmath>
#include <limits>

namespace manager::adapters::remote_control {
namespace {
namespace app = application::remote_control;
bool keys(const QJsonObject &object, std::initializer_list<QString> expected) {
    if (object.size() != static_cast<qsizetype>(expected.size()))
        return false;
    for (const auto &key : expected)
        if (!object.contains(key))
            return false;
    return true;
}
std::optional<int> percent(const QJsonObject &parameters) {
    const auto value = parameters.value(QStringLiteral("percent"));
    if (!keys(parameters, {QStringLiteral("percent")}) || !value.isDouble())
        return std::nullopt;
    const auto number = value.toDouble();
    if (!std::isfinite(number) || number < 0 || number > 100 || std::trunc(number) != number)
        return std::nullopt;
    return static_cast<int>(number);
}
std::optional<app::Command> profile(const QJsonObject &parameters) {
    if (!keys(parameters, {QStringLiteral("profile")}))
        return std::nullopt;
    const auto value = parameters.value(QStringLiteral("profile")).toString();
    if (value == QStringLiteral("quiet"))
        return app::SetFirmwareProfile{app::FirmwareProfile::Quiet};
    if (value == QStringLiteral("balanced"))
        return app::SetFirmwareProfile{app::FirmwareProfile::Balanced};
    if (value == QStringLiteral("performance"))
        return app::SetFirmwareProfile{app::FirmwareProfile::Performance};
    return std::nullopt;
}
std::optional<app::Command> parameterless(const QString &action) {
    if (action == QStringLiteral("session.lock"))
        return app::LockSession{};
    if (action == QStringLiteral("system.shutdown"))
        return app::Shutdown{};
    if (action == QStringLiteral("media.play"))
        return app::Media{app::MediaAction::Play};
    if (action == QStringLiteral("media.pause"))
        return app::Media{app::MediaAction::Pause};
    if (action == QStringLiteral("media.next"))
        return app::Media{app::MediaAction::Next};
    if (action == QStringLiteral("media.previous"))
        return app::Media{app::MediaAction::Previous};
    return std::nullopt;
}
std::optional<app::Command> setting(const QString &action, const QJsonObject &parameters) {
    if (action == QStringLiteral("brightness.set") || action == QStringLiteral("volume.set")) {
        const auto value = percent(parameters);
        if (!value)
            return std::nullopt;
        return action == QStringLiteral("brightness.set") ? app::Command{app::SetBrightness{*value}}
                                                          : app::Command{app::SetVolume{*value}};
    }
    if (action == QStringLiteral("volume.mute") && keys(parameters, {QStringLiteral("muted")}) &&
        parameters.value(QStringLiteral("muted")).isBool())
        return app::SetMute{parameters.value(QStringLiteral("muted")).toBool()};
    if (action == QStringLiteral("firmware_profile.set"))
        return profile(parameters);
    if (action == QStringLiteral("power_scheme.set") && keys(parameters, {QStringLiteral("id")})) {
        const auto id = parameters.value(QStringLiteral("id"));
        if (id.isString() && !id.toString().isEmpty() && id.toString().size() <= 128 &&
            !id.toString().contains(QChar::Null))
            return app::SetPowerScheme{id.toString().toStdString()};
    }
    return std::nullopt;
}
QString profile_name(app::FirmwareProfile value) {
    switch (value) {
    case app::FirmwareProfile::Quiet:
        return QStringLiteral("quiet");
    case app::FirmwareProfile::Balanced:
        return QStringLiteral("balanced");
    case app::FirmwareProfile::Performance:
        return QStringLiteral("performance");
    }
    return {};
}
QString playback_name(app::Playback value) {
    switch (value) {
    case app::Playback::Playing:
        return QStringLiteral("playing");
    case app::Playback::Paused:
        return QStringLiteral("paused");
    case app::Playback::Stopped:
        return QStringLiteral("stopped");
    }
    return {};
}
QJsonValue json_value(const std::string &value) {
    return QString::fromStdString(value);
}
QJsonValue json_value(std::uint64_t value) {
    if (value > static_cast<std::uint64_t>(std::numeric_limits<qint64>::max()))
        return QJsonValue::Null;
    return static_cast<qint64>(value);
}
QJsonValue json_value(double value) {
    return std::isfinite(value) ? QJsonValue(value) : QJsonValue::Null;
}
QJsonValue json_value(int value) {
    return value;
}
QJsonValue json_value(bool value) {
    return value;
}
QJsonValue json_value(app::FirmwareProfile value) {
    return profile_name(value);
}
QJsonValue json_value(app::Playback value) {
    return playback_name(value);
}
struct SnapshotFields {
    QJsonObject values;
    QJsonObject metadata;

    template <typename T> void observe(const QString &key, const app::Observation<T> &observation) {
        const auto value = observation.status == app::ObservationStatus::Known && observation.value
                               ? json_value(*observation.value)
                               : QJsonValue(QJsonValue::Null);
        values.insert(key, value);
        metadata.insert(key, QJsonObject{{QStringLiteral("available"), !value.isNull()},
                                         {QStringLiteral("observed_at_ms"),
                                          static_cast<qint64>(observation.observed_at_ms)}});
    }
};
} // namespace
std::optional<app::Command> command_from_json(const QJsonObject &object) {
    if (!keys(object, {QStringLiteral("action"), QStringLiteral("parameters")}) ||
        !object.value(QStringLiteral("action")).isString() ||
        !object.value(QStringLiteral("parameters")).isObject())
        return std::nullopt;
    const auto action = object.value(QStringLiteral("action")).toString();
    const auto parameters = object.value(QStringLiteral("parameters")).toObject();
    return parameters.isEmpty() ? parameterless(action) : setting(action, parameters);
}
QString status_name(app::Status status) {
    switch (status) {
    case app::Status::Accepted:
        return QStringLiteral("accepted");
    case app::Status::Confirmed:
        return QStringLiteral("confirmed");
    case app::Status::Denied:
        return QStringLiteral("denied");
    case app::Status::Unsupported:
        return QStringLiteral("unsupported");
    case app::Status::Unavailable:
        return QStringLiteral("unavailable");
    case app::Status::Incompatible:
        return QStringLiteral("incompatible");
    case app::Status::TimedOut:
        return QStringLiteral("timed_out");
    case app::Status::UnknownOutcome:
        return QStringLiteral("unknown_outcome");
    case app::Status::Busy:
        return QStringLiteral("busy");
    case app::Status::InvalidRequest:
        return QStringLiteral("invalid_request");
    }
    return QStringLiteral("invalid_request");
}
QJsonObject result_json(const app::Result &result) {
    return {{QStringLiteral("status"), status_name(result.status)},
            {QStringLiteral("operation_id"), QString::fromStdString(result.operation_id)},
            {QStringLiteral("detail"), QString::fromStdString(result.detail)}};
}
namespace {
QString telemetry_name(app::TelemetryField field) {
    switch (field) {
    case app::TelemetryField::CpuPercent:
        return QStringLiteral("cpu_percent");
    case app::TelemetryField::MemoryUsedBytes:
        return QStringLiteral("memory_used_bytes");
    case app::TelemetryField::MemoryTotalBytes:
        return QStringLiteral("memory_total_bytes");
    case app::TelemetryField::BatteryPercent:
        return QStringLiteral("battery_percent");
    case app::TelemetryField::BatteryPowerWatts:
        return QStringLiteral("battery_power_watts");
    case app::TelemetryField::AcOnline:
        return QStringLiteral("ac_online");
    case app::TelemetryField::BatteryCharging:
        return QStringLiteral("battery_charging");
    }
    return {};
}
} // namespace
QJsonObject access_json(const app::Access &access) {
    return {{QStringLiteral("enabled"), access.enabled},
            {QStringLiteral("read"), access.read},
            {QStringLiteral("control"), access.control},
            {QStringLiteral("allow_lock"), access.allow_lock},
            {QStringLiteral("allow_shutdown"), access.allow_shutdown}};
}
QJsonObject capabilities_json(const app::Capabilities &capabilities) {
    QJsonArray schemes;
    for (const auto &scheme : capabilities.power_schemes)
        schemes.append(QString::fromStdString(scheme));
    QJsonArray telemetry;
    for (const auto field : capabilities.telemetry)
        telemetry.append(telemetry_name(field));
    return {{QStringLiteral("status"), status_name(capabilities.status)},
            {QStringLiteral("brightness"), capabilities.brightness},
            {QStringLiteral("volume"), capabilities.volume},
            {QStringLiteral("mute"), capabilities.mute},
            {QStringLiteral("media_play"), capabilities.media_play},
            {QStringLiteral("media_pause"), capabilities.media_pause},
            {QStringLiteral("media_next"), capabilities.media_next},
            {QStringLiteral("media_previous"), capabilities.media_previous},
            {QStringLiteral("lock"), capabilities.lock},
            {QStringLiteral("shutdown"), capabilities.shutdown},
            {QStringLiteral("firmware_profile"), capabilities.firmware_profile},
            {QStringLiteral("power_scheme"), capabilities.power_scheme},
            {QStringLiteral("power_schemes"), schemes},
            {QStringLiteral("telemetry"), telemetry}};
}
QJsonObject snapshot_json(const app::Snapshot &snapshot) {
    SnapshotFields fields;
    fields.values.insert(QStringLiteral("status"), status_name(snapshot.status));
    fields.observe(QStringLiteral("brightness"), snapshot.brightness);
    fields.observe(QStringLiteral("volume"), snapshot.volume);
    fields.observe(QStringLiteral("muted"), snapshot.muted);
    fields.observe(QStringLiteral("playback"), snapshot.playback);
    fields.observe(QStringLiteral("firmware_profile"), snapshot.firmware_profile);
    fields.observe(QStringLiteral("power_scheme"), snapshot.power_scheme);
    fields.observe(QStringLiteral("cpu_percent"), snapshot.cpu_percent);
    fields.observe(QStringLiteral("memory_used_bytes"), snapshot.memory_used_bytes);
    fields.observe(QStringLiteral("memory_total_bytes"), snapshot.memory_total_bytes);
    fields.observe(QStringLiteral("battery_percent"), snapshot.battery_percent);
    fields.observe(QStringLiteral("battery_power_watts"), snapshot.battery_power_watts);
    fields.observe(QStringLiteral("ac_online"), snapshot.ac_online);
    fields.observe(QStringLiteral("battery_charging"), snapshot.battery_charging);
    fields.values.insert(QStringLiteral("_observations"), fields.metadata);
    return fields.values;
}
} // namespace manager::adapters::remote_control
