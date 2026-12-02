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
    Access access(const Caller &caller) const;
    // Cached capability discovery is available to an enabled reader or controller.
    Capabilities capabilities(const Caller &caller) const;
    ReadResult read(const Caller &caller) const;
    // The transport identifies the caller independently of request JSON.
    void submit(const Caller &caller, std::string operation_id, Command command, TimePoint deadline,
                Completion complete);
    // Runtime timer invokes this at the operation deadline. Timeout never releases running work.
    void expire(TimePoint now);

  private:
    struct State;
    std::shared_ptr<State> state_;
};
} // namespace manager::application::remote_control
