#pragma once
#include "application/audio/volume_port.hpp"
#include "application/battery/telemetry.hpp"
#include "application/display/brightness_port.hpp"
#include "application/media/control_port.hpp"
#include "application/performance/performance_control.hpp"
#include "application/power/scheme_port.hpp"
#include "application/remote_control/model.hpp"
#include "application/system/session_control_port.hpp"
#include "application/telemetry/system_port.hpp"
#include <QObject>
#include <QThreadPool>
#include <memory>

namespace manager::adapters {
struct RemoteDependencies {
    std::shared_ptr<application::display::BrightnessPort> brightness{};
    std::shared_ptr<application::performance::PerformanceControl> performance{};
    std::shared_ptr<application::power::SchemePort> schemes{};
    std::shared_ptr<application::battery::TelemetryPort> battery{};
    std::shared_ptr<application::audio::VolumePort> volume{};
    std::shared_ptr<application::media::ControlPort> media{};
    std::shared_ptr<application::system::SessionControlPort> session{};
    std::shared_ptr<application::telemetry::SystemPort> system{};
    // Composition qualifies operations without read-only capability APIs.
    bool media_commands{};
    bool session_commands{};
    std::function<application::remote_control::Status()> write_readiness{};
};
// Own this on the resident event thread. Native work never runs on this QObject's
// thread. The injected pool must outlive it; running jobs retain their dependencies.
class RemoteGateway final : public QObject, public application::remote_control::GatewayPort {
    Q_OBJECT
  public:
    explicit RemoteGateway(RemoteDependencies dependencies, QThreadPool &workers, QObject *parent = nullptr);
    ~RemoteGateway() override;
    application::remote_control::Capabilities capabilities() const override;
    application::remote_control::Snapshot snapshot() const override;
    bool execute(application::remote_control::Command command,
                 application::remote_control::TimePoint deadline,
                 application::remote_control::Completion complete,
                 application::remote_control::DispatchGuard guard) override;
    // Native change events call this. Repeated requests coalesce to one follow-up;
    // the runtime may also invoke it for its ten-second missed-event reconciliation.
    void refresh();

  signals:
    void changed();

  private:
    struct State;
    struct Work;
    void finished(Work result);
    bool publish(Work &result);
    void start(std::function<Work()> task);
    std::shared_ptr<State> state_;
    QThreadPool &workers_;
};
} // namespace manager::adapters
