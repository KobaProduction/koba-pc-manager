#include "application/remote_control/service.hpp"
#include <algorithm>
#include <deque>
#include <mutex>
#include <utility>

namespace manager::application::remote_control {
namespace {
constexpr auto maximum_deadline = std::chrono::seconds(30);
constexpr std::size_t replay_capacity = 128;
bool valid_id(const std::string &value) {
    return !value.empty() && value.size() <= 128 &&
           std::all_of(value.begin(), value.end(), [](unsigned char character) {
               return (character >= 'a' && character <= 'z') || (character >= 'A' && character <= 'Z') ||
                      (character >= '0' && character <= '9') || character == '-' || character == '_';
           });
}
struct ValidCommand {
    bool operator()(const SetBrightness &value) const {
        return value.percent >= 0 && value.percent <= 100;
    }
    bool operator()(const SetVolume &value) const {
        return value.percent >= 0 && value.percent <= 100;
    }
    bool operator()(SetMute) const {
        return true;
    }
    bool operator()(Media value) const {
        return value.action == MediaAction::Play || value.action == MediaAction::Pause ||
               value.action == MediaAction::Next || value.action == MediaAction::Previous;
    }
    bool operator()(LockSession) const {
        return true;
    }
    bool operator()(Shutdown) const {
        return true;
    }
    bool operator()(SetFirmwareProfile value) const {
        return value.profile == FirmwareProfile::Quiet || value.profile == FirmwareProfile::Balanced ||
               value.profile == FirmwareProfile::Performance;
    }
    bool operator()(const SetPowerScheme &value) const {
        return !value.id.empty() && value.id.size() <= 128 &&
               std::none_of(value.id.begin(), value.id.end(),
                            [](unsigned char character) { return character < 32 || character == 127; });
    }
};
struct SupportedCommand {
    const Capabilities &capabilities;
    bool operator()(SetBrightness) const {
        return capabilities.brightness;
    }
    bool operator()(SetVolume) const {
        return capabilities.volume;
    }
    bool operator()(SetMute) const {
        return capabilities.mute;
    }
    bool operator()(Media value) const {
        switch (value.action) {
        case MediaAction::Play:
            return capabilities.media_play;
        case MediaAction::Pause:
            return capabilities.media_pause;
        case MediaAction::Next:
            return capabilities.media_next;
        case MediaAction::Previous:
            return capabilities.media_previous;
        }
        return false;
    }
    bool operator()(LockSession) const {
        return capabilities.lock;
    }
    bool operator()(Shutdown) const {
        return capabilities.shutdown;
    }
    bool operator()(SetFirmwareProfile) const {
        return capabilities.firmware_profile;
    }
    bool operator()(const SetPowerScheme &value) const {
        return capabilities.power_scheme &&
               std::find(capabilities.power_schemes.begin(), capabilities.power_schemes.end(), value.id) !=
                   capabilities.power_schemes.end();
    }
};
const Access *access_for(const Policy &policy, Origin origin) {
    switch (origin) {
    case Origin::Mcp:
        return &policy.mcp;
    case Origin::HomeAssistant:
        return &policy.home_assistant;
    }
    return nullptr;
}
enum class Grant : std::uint8_t { Control, Lock, Shutdown };
Grant required_grant(const Command &command) {
    if (std::holds_alternative<LockSession>(command))
        return Grant::Lock;
    if (std::holds_alternative<Shutdown>(command))
        return Grant::Shutdown;
    return Grant::Control;
}
bool authorized(const Policy &policy, Origin origin, Grant grant) {
    const auto *access = access_for(policy, origin);
    if (!access || !access->enabled || !access->control)
        return false;
    switch (grant) {
    case Grant::Control:
        return true;
    case Grant::Lock:
        return access->allow_lock;
    case Grant::Shutdown:
        return access->allow_shutdown;
    }
    return false;
}
Status request_status(const std::string &id, const Command &command, TimePoint deadline, TimePoint now) {
    if (!valid_id(id) || !std::visit(ValidCommand{}, command))
        return Status::InvalidRequest;
    if (deadline <= now)
        return Status::TimedOut;
    return deadline - now <= maximum_deadline ? Status::Accepted : Status::InvalidRequest;
}
} // namespace

struct Service::State {
    struct Running {
        std::string id;
        TimePoint deadline;
        Completion complete;
        std::uint64_t generation{};
        Origin origin;
        Grant grant;
        bool revoked{};
        bool dispatched{};
    };
    struct ReplayKey {
        Origin origin;
        std::string id;
    };
    mutable std::mutex mutex;
    std::shared_ptr<GatewayPort> gateway;
    Policy policy;
    Clock clock;
    std::optional<Running> running;
    std::deque<ReplayKey> recent;
    std::uint64_t generation{};
    bool closed{};
    struct Reservation {
        Status status;
        std::uint64_t token{};
    };
    Capabilities cached_capabilities() const {
        if (!gateway)
            return {};
        try {
            return gateway->capabilities();
        } catch (...) {
            return {};
        }
    }
    Reservation prepare(Origin origin, const std::string &id, const Command &command, TimePoint deadline,
                        Completion &complete) {
        const auto capabilities = cached_capabilities();
        const std::lock_guard lock(mutex);
        const auto status = reserve(origin, id, command, deadline, complete, capabilities);
        return {status, status == Status::Accepted ? generation : 0};
    }
    static void launch(const std::shared_ptr<State> &state, Command command, TimePoint deadline,
                       std::uint64_t token) {
        try {
            if (!state->gateway->execute(
                    std::move(command), deadline,
                    [state, token](Result result) { state->finish(token, std::move(result)); },
                    [state, token] { return state->permit_dispatch(token); }))
                state->finish(token, {Status::Unavailable, {}, {}});
        } catch (...) {
            state->finish(token, {Status::UnknownOutcome, {}, {}});
        }
    }
    bool permit_dispatch(std::uint64_t token) {
        const std::lock_guard lock(mutex);
        if (closed || !running || running->generation != token || running->revoked || running->dispatched ||
            clock() >= running->deadline)
            return false;
        running->dispatched = true;
        return true;
    }
    Status reserve(Origin origin, const std::string &id, const Command &command, TimePoint deadline,
                   Completion &complete, const Capabilities &capabilities) {
        if (closed || !authorized(policy, origin, required_grant(command)))
            return Status::Denied;
        if (std::any_of(recent.begin(), recent.end(),
                        [&](const auto &key) { return key.origin == origin && key.id == id; }))
            return Status::InvalidRequest;
        return reserve_supported(origin, id, command, deadline, complete, capabilities);
    }
    Status reserve_supported(Origin origin, const std::string &id, const Command &command, TimePoint deadline,
                             Completion &complete, const Capabilities &capabilities) {
        if (running)
            return Status::Busy;
        if (capabilities.status != Status::Confirmed)
            return capabilities.status == Status::Incompatible ? Status::Incompatible : Status::Unavailable;
        if (!std::visit(SupportedCommand{capabilities}, command))
            return Status::Unsupported;
        if (deadline <= clock())
            return Status::TimedOut;
        running = Running{id, deadline, std::move(complete), ++generation, origin, required_grant(command)};
        recent.push_back({origin, id});
        if (recent.size() > replay_capacity)
            recent.pop_front();
        return Status::Accepted;
    }
    void finish(std::uint64_t token, Result result) {
        Completion complete;
        {
            const std::lock_guard lock(mutex);
            if (!running || running->generation != token)
                return;
            if (closed) {
                running.reset();
                return;
            }
            result.operation_id = running->id;
            if (clock() >= running->deadline)
                result.status = Status::TimedOut;
            complete = std::move(running->complete);
            running.reset();
        }
        if (complete)
            complete(std::move(result));
    }
};

Service::Service(std::shared_ptr<GatewayPort> gateway, Policy policy, Clock clock)
    : state_(std::make_shared<State>()) {
    state_->gateway = std::move(gateway);
    state_->policy = policy;
    state_->clock = clock ? std::move(clock) : [] { return std::chrono::steady_clock::now(); };
}
Service::~Service() {
    const std::lock_guard lock(state_->mutex);
    state_->closed = true;
    auto &running = state_->running;
    if (running)
        running->complete = {};
}
void Service::set_policy(Policy policy) {
    const std::lock_guard lock(state_->mutex);
    state_->policy = policy;
    auto &running = state_->running;
    if (running && !running->dispatched && !authorized(policy, running->origin, running->grant))
        running->revoked = true;
}
Policy Service::policy() const {
    const std::lock_guard lock(state_->mutex);
    return state_->policy;
}

Capabilities Service::capabilities(Origin origin) const {
    const auto policy_snapshot = policy();
    const auto *access = access_for(policy_snapshot, origin);
    if (!access || !access->enabled || (!access->read && !access->control)) {
        Capabilities capabilities;
        capabilities.status = Status::Denied;
        return capabilities;
    }
    return state_->cached_capabilities();
}

ReadResult Service::read(Origin origin) const {
    const auto policy_snapshot = policy();
    const auto *access = access_for(policy_snapshot, origin);
    if (!access || !access->enabled || !access->read)
        return {Status::Denied, {}, {}};
    if (!state_->gateway)
        return {};
    try {
        auto capabilities = state_->gateway->capabilities();
        auto snapshot = state_->gateway->snapshot();
        const auto status = capabilities.status == Status::Confirmed ? snapshot.status : capabilities.status;
        return {status, std::move(capabilities), std::move(snapshot)};
    } catch (...) {
        return {};
    }
}
void Service::submit(Origin origin, std::string operation_id, Command command, TimePoint deadline,
                     Completion complete) {
    if (!complete)
        return;
    const auto state = state_;
    State::Reservation reservation{request_status(operation_id, command, deadline, state->clock())};
    if (reservation.status == Status::Accepted)
        reservation = state->prepare(origin, operation_id, command, deadline, complete);
    if (reservation.status != Status::Accepted) {
        complete({reservation.status, std::move(operation_id), {}});
        return;
    }
    State::launch(state, std::move(command), deadline, reservation.token);
}
void Service::expire(TimePoint now) {
    Completion complete;
    std::string id;
    {
        const std::lock_guard lock(state_->mutex);
        auto &running = state_->running;
        if (!running || now < running->deadline)
            return;
        id = running->id;
        if (!state_->closed)
            complete = std::move(running->complete);
    }
    if (complete)
        complete({Status::TimedOut, std::move(id), {}});
}
} // namespace manager::application::remote_control
