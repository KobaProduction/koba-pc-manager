#pragma once
#include "application/remote_control/connection_settings.hpp"
#include <QSslConfiguration>

namespace manager::session {
QSslConfiguration load_remote_tls(const application::remote_control::ConnectionSettings &settings);
}
