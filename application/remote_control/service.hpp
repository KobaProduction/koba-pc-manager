#pragma once
#include "application/remote_control/model.hpp"
#include <memory>

namespace manager::application::remote_control {
class Service {
  public:
    using Clock = std::function<TimePoint()>;
    explicit Service(std::shared_ptr<GatewayPort> gateway, Policy policy = {}, Clock clock = {});
    ~Service();
    Service(const Service &) = delete;
    Service &operator=(const Service &) = delete;
    void set_policy(Policy policy);
    Policy policy() const;
    // Cached capability discovery is available to an enabled reader or controller.
    Capabilities capabilities(Origin origin) const;
    ReadResult read(Origin origin) const;
    // Origin comes exclusively from the authenticated inbound transport, never request JSON.
    void submit(Origin origin, std::string operation_id, Command command, TimePoint deadline,
                Completion complete);
    // Runtime timer invokes this at the operation deadline. Timeout never releases running work.
    void expire(TimePoint now);

  private:
    struct State;
    std::shared_ptr<State> state_;
};
} // namespace manager::application::remote_control
