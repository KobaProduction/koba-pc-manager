#pragma once
#include "application/remote_control/network_status.hpp"

namespace manager::adapters::remote_control {
std::vector<application::remote_control::InterfaceAddress> read_interface_addresses();
}
