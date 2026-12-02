#include "adapters/remote_control/home_assistant_discovery.hpp"
#include <QProcess>
#include <QStandardPaths>
#include <utility>

namespace manager::adapters::remote_control {
struct HomeAssistantDiscovery::State {
    State(QString id, QString name) : device_id(std::move(id)), device_name(std::move(name)) {
        QObject::connect(&publisher, &QProcess::finished, &publisher, [this](int exit, QProcess::ExitStatus) {
            if (std::exchange(stopping, false))
                start();
            else if (exit != 0)
                qWarning("Home Assistant DNS-SD publisher stopped: %d", exit);
        });
        QObject::connect(&publisher, &QProcess::started, &publisher, [this] {
            if (stopping)
                publisher.kill();
        });
        QObject::connect(&publisher, &QProcess::errorOccurred, &publisher,
                         [this](QProcess::ProcessError error) {
                             if (error == QProcess::FailedToStart) {
                                 stopping = false;
                                 qWarning("Home Assistant DNS-SD publisher could not start");
                             }
                         });
        publisher.setStandardOutputFile(QProcess::nullDevice());
        publisher.setStandardErrorFile(QProcess::nullDevice());
    }
    void start() {
        if (port == 0)
            return;
        const auto executable = QStandardPaths::findExecutable(QStringLiteral("avahi-publish-service"));
        if (executable.isEmpty()) {
            qWarning("Home Assistant discovery requires avahi-publish-service");
            return;
        }
        publisher.start(executable,
                        {QStringLiteral("RedmiBook-%1").arg(device_id.left(8)),
                         QString::fromLatin1(home_assistant_service_type), QString::number(port),
                         QStringLiteral("id=") + device_id, QStringLiteral("name=") + device_name});
    }
    QString device_id;
    QString device_name;
    quint16 port{};
    bool stopping{};
    QProcess publisher;
};
HomeAssistantDiscovery::HomeAssistantDiscovery(QString device_id, QString device_name)
    : state_(std::make_unique<State>(std::move(device_id), std::move(device_name))) {}
HomeAssistantDiscovery::~HomeAssistantDiscovery() {
    set_port(0, {});
}
void HomeAssistantDiscovery::set_port(quint16 port, std::span<const DiscoveryLink>) {
    if (state_->port == port)
        return;
    state_->port = port;
    if (state_->publisher.state() == QProcess::NotRunning)
        state_->start();
    else {
        state_->stopping = true;
        state_->publisher.kill();
    }
}
} // namespace manager::adapters::remote_control
