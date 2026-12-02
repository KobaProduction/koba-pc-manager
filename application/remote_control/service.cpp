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
bool equal_verifier(const std::string &expected, const std::string &actual) {
    if (expected.size() != 64 || actual.size() != expected.size())
        return false;
    unsigned int difference{};
    for (std::size_t index = 0; index < expected.size(); ++index) {
        const auto left = static_cast<unsigned int>(static_cast<unsigned char>(expected[index]));
        const auto right = static_cast<unsigned int>(static_cast<unsigned char>(actual[index]));
        difference |= left ^ right;
    }
    return difference == 0;
}
const McpToken *token_for(const Policy &policy, const Caller &caller) {
    const auto entry = std::ranges::find_if(policy.mcp_tokens, [&](const McpToken &token) {
        return equal_verifier(token.digest, caller.digest);
    });
    return entry != policy.mcp_tokens.end() ? &*entry : nullptr;
}
Access access_for(const Policy &policy, const Caller &caller) {
    switch (caller.origin) {
    case Origin::Mcp:
        if (caller.digest.empty())
            return policy.mcp;
        if (const auto *token = token_for(policy, caller))
            return token->access;
        return {};
    case Origin::HomeAssistant:
        return policy.home_assistant;
    }
    return {};
}
struct RequiredGrant {
    Grant operator()(SetBrightness) const {
        return Grant::Brightness;
    }
    Grant operator()(SetVolume) const {
        return Grant::Volume;
    }
    Grant operator()(SetMute) const {
        return Grant::Volume;
    }
    Grant operator()(Media) const {
        return Grant::Media;
    }
    Grant operator()(SetFirmwareProfile) const {
        return Grant::FirmwareProfile;
    }
    Grant operator()(const SetPowerScheme &) const {
        return Grant::PowerScheme;
    }
    Grant operator()(LockSession) const {
        return Grant::Lock;
    }
    Grant operator()(Shutdown) const {
        return Grant::Shutdown;
    }
};
Capabilities permitted_capabilities(Capabilities caps, const Access &access) {
    caps.brightness &= access.allows(Grant::Brightness);
    caps.volume &= access.allows(Grant::Volume);
    caps.mute &= access.allows(Grant::Volume);
    const bool media = access.allows(Grant::Media);
    caps.media_play &= media;
    caps.media_pause &= media;
    caps.media_next &= media;
    caps.media_previous &= media;
    caps.firmware_profile &= access.allows(Grant::FirmwareProfile);
    caps.power_scheme &= access.allows(Grant::PowerScheme);
    caps.lock &= access.allows(Grant::Lock);
    caps.shutdown &= access.allows(Grant::Shutdown);
    if (!caps.power_scheme)
        caps.power_schemes.clear();
    return caps;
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
        Caller caller;
        Grant grant;
        bool revoked{};
        bool dispatched{};
    };
    struct ReplayKey {
        Origin origin;
        std::string client;
        std::string id;
        bool operator==(const ReplayKey &) const = default;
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
    Reservation prepare(const Caller &caller, const std::string &id, const Command &command,
                        TimePoint deadline, Completion &complete) {
        const auto capabilities = cached_capabilities();
        const std::lock_guard lock(mutex);
        const auto status = reserve(caller, id, command, deadline, complete, capabilities);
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
    Status reserve(const Caller &caller, const std::string &id, const Command &command, TimePoint deadline,
                   Completion &complete, const Capabilities &capabilities) {
        const auto grant = std::visit(RequiredGrant{}, command);
        const bool named = caller.origin == Origin::Mcp && !caller.digest.empty();
        const auto *entry = named ? token_for(policy, caller) : nullptr;
        const auto access = named ? (entry ? entry->access : Access{}) : access_for(policy, caller);
        if (closed || !access.allows(grant))
            return Status::Denied;
        ReplayKey key{caller.origin, entry ? entry->id : std::string{}, id};
        if (std::ranges::find(recent, key) != recent.end())
            return Status::InvalidRequest;
        return reserve_supported(caller, std::move(key), command, deadline, complete, capabilities);
    }
    Status reserve_supported(const Caller &caller, ReplayKey key, const Command &command, TimePoint deadline,
                             Completion &complete, const Capabilities &capabilities) {
        if (running)
            return Status::Busy;
        if (capabilities.status != Status::Confirmed)
            return capabilities.status == Status::Incompatible ? Status::Incompatible : Status::Unavailable;
        if (!std::visit(SupportedCommand{capabilities}, command))
            return Status::Unsupported;
        if (deadline <= clock())
            return Status::TimedOut;
        running = Running{key.id,       deadline, std::move(complete),
                          ++generation, caller,   std::visit(RequiredGrant{}, command)};
        recent.push_back(std::move(key));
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
    state_->policy = std::move(policy);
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
    state_->policy = std::move(policy);
    auto &running = state_->running;
    if (running && !running->dispatched &&
        !access_for(state_->policy, running->caller).allows(running->grant))
        running->revoked = true;
}
Policy Service::policy() const {
    const std::lock_guard lock(state_->mutex);
    return state_->policy;
}

Access Service::access(const Caller &caller) const {
    const std::lock_guard lock(state_->mutex);
    return access_for(state_->policy, caller);
}
Capabilities Service::capabilities(const Caller &caller) const {
    const auto grants = access(caller);
    if (!grants.enabled || !(grants.read || grants.effective_device_permissions() || grants.allow_lock ||
                             grants.allow_shutdown)) {
        Capabilities capabilities;
        capabilities.status = Status::Denied;
        return capabilities;
    }
    return permitted_capabilities(state_->cached_capabilities(), grants);
}

ReadResult Service::read(const Caller &caller) const {
    const auto grants = access(caller);
    if (!grants.allows(Grant::Read))
        return {Status::Denied, {}, {}};
    if (!state_->gateway)
        return {};
    try {
        auto capabilities = permitted_capabilities(state_->gateway->capabilities(), grants);
        auto snapshot = state_->gateway->snapshot();
        const auto status = capabilities.status == Status::Confirmed ? snapshot.status : capabilities.status;
        return {status, std::move(capabilities), std::move(snapshot)};
    } catch (...) {
        return {};
    }
}
void Service::submit(const Caller &caller, std::string operation_id, Command command, TimePoint deadline,
                     Completion complete) {
    if (!complete)
        return;
    const auto state = state_;
    State::Reservation reservation{request_status(operation_id, command, deadline, state->clock())};
    if (reservation.status == Status::Accepted)
        reservation = state->prepare(caller, operation_id, command, deadline, complete);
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
