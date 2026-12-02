#pragma once
#include "adapters/remote_control/interface_addresses.hpp"
#include <QString>
#include <memory>
#include <span>

namespace manager::adapters::remote_control {
// A port of zero withdraws the DNS-SD advertisement.
class HomeAssistantDiscovery {
  public:
    HomeAssistantDiscovery(QString device_id, QString device_name);
    ~HomeAssistantDiscovery();
    void set_port(quint16 port, std::span<const DiscoveryLink> links);

  private:
    struct State;
    std::unique_ptr<State> state_;
};

inline constexpr auto home_assistant_service_type = "_redmibook._tcp";
} // namespace manager::adapters::remote_control
