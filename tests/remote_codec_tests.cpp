#include "adapters/remote_control/json_codec.hpp"
#include <QJsonArray>
#include <limits>

namespace {
namespace codec = manager::adapters::remote_control;
namespace app = manager::application::remote_control;
QJsonObject command(const QString &action, const QJsonObject &parameters = {}) {
    return {{QStringLiteral("action"), action}, {QStringLiteral("parameters"), parameters}};
}
bool commands() {
    const auto parsed = codec::command_from_json(command("brightness.set", {{"percent", 42}}));
    const auto *brightness = parsed ? std::get_if<app::SetBrightness>(&*parsed) : nullptr;
    if (!brightness || brightness->percent != 42)
        return false;
    const QJsonArray invalid{-1, 101, 2.5, "50", true, QJsonValue::Null};
    for (const auto &value : invalid)
        if (codec::command_from_json(command("volume.set", {{"percent", value}})))
            return false;
    return !codec::command_from_json(command("shell.run", {{"command", "whoami"}})) &&
           !codec::command_from_json(command("system.shutdown", {{"force", true}})) &&
           !codec::command_from_json({{"action", "system.shutdown"}}) &&
           !codec::command_from_json(
               {{"action", "session.lock"}, {"parameters", QJsonObject{}}, {"origin", "mcp"}}) &&
           codec::command_from_json(command("media.pause")).has_value() &&
           codec::command_from_json(command("volume.mute", {{"muted", true}})).has_value();
}
bool observations() {
    app::Snapshot snapshot;
    snapshot.status = app::Status::Confirmed;
    snapshot.brightness = {42, app::ObservationStatus::Known, 1234};
    snapshot.volume = {70, app::ObservationStatus::Unavailable, 1200};
    snapshot.cpu_percent = {std::numeric_limits<double>::quiet_NaN(), app::ObservationStatus::Known, 1234};
    snapshot.battery_power_watts = {-12.5, app::ObservationStatus::Known, 1234};
    const auto json = codec::snapshot_json(snapshot);
    const auto metadata = json.value("_observations").toObject();
    return json.value("brightness").toInt() == 42 && json.value("volume").isNull() &&
           json.value("cpu_percent").isNull() && json.value("battery_percent").isNull() &&
           json.value("battery_power_watts").toDouble() == -12.5 &&
           metadata.value("brightness").toObject().value("observed_at_ms").toInteger() == 1234 &&
           !metadata.value("volume").toObject().value("available").toBool();
}
} // namespace
int main() {
    return commands() && observations() ? 0 : 1;
}
