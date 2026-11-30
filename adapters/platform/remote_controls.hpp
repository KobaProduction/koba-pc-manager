#pragma once
#include "application/audio/volume_port.hpp"
#include "application/media/control_port.hpp"
#include "application/system/session_control_port.hpp"
#include "application/telemetry/system_port.hpp"
#include <memory>

namespace manager::adapters {
std::shared_ptr<application::audio::VolumePort> make_volume();
std::shared_ptr<application::media::ControlPort> make_media_control();
std::shared_ptr<application::system::SessionControlPort> make_session_control();
std::shared_ptr<application::telemetry::SystemPort> make_system_telemetry();
} // namespace manager::adapters
