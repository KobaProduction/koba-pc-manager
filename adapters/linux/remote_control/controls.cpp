#include "adapters/platform/remote_controls.hpp"

namespace manager::adapters {
namespace {
class VolumeUnavailable final : public application::audio::VolumePort {
  public:
    application::audio::Observation read() const override {
        return {application::audio::Status::NotImplemented, {}, {}};
    }
    application::audio::Observation set_percent(unsigned int) const override {
        return read();
    }
    application::audio::Observation set_muted(bool) const override {
        return read();
    }
};
class MediaUnavailable final : public application::media::ControlPort {
  public:
    application::media::Status execute(application::media::Command) const override {
        return application::media::Status::NotImplemented;
    }
};
class SessionUnavailable final : public application::system::SessionControlPort {
  public:
    application::system::Status lock() const override {
        return application::system::Status::NotImplemented;
    }
    application::system::Status shutdown() const override {
        return application::system::Status::NotImplemented;
    }
};
class TelemetryUnavailable final : public application::telemetry::SystemPort {
  public:
    application::telemetry::Snapshot read() override {
        return {application::telemetry::Status::NotImplemented, {}, {}, {}};
    }
};
} // namespace
std::shared_ptr<application::audio::VolumePort> make_volume() {
    return std::make_shared<VolumeUnavailable>();
}
std::shared_ptr<application::media::ControlPort> make_media_control() {
    return std::make_shared<MediaUnavailable>();
}
std::shared_ptr<application::system::SessionControlPort> make_session_control() {
    return std::make_shared<SessionUnavailable>();
}
std::shared_ptr<application::telemetry::SystemPort> make_system_telemetry() {
    return std::make_shared<TelemetryUnavailable>();
}
} // namespace manager::adapters
