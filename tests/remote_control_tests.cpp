#include "application/remote_control/service.hpp"
#include <cstdlib>
#include <iostream>
#include <memory>
#include <utility>

namespace {
namespace remote = manager::application::remote_control;
using namespace std::chrono_literals;
void require(bool condition, const char *message) {
    if (!condition) {
        std::cerr << message << '\n';
        std::exit(1);
    }
}
class Gateway final : public remote::GatewayPort {
  public:
    remote::Capabilities catalog;
    remote::Snapshot state;
    remote::Completion pending;
    remote::DispatchGuard dispatch;
    int executions{};
    bool accepts{true};
    Gateway() {
        catalog.status = state.status = remote::Status::Confirmed;
        catalog.brightness = catalog.volume = catalog.mute = catalog.lock = catalog.shutdown = true;
        catalog.firmware_profile = catalog.power_scheme = true;
        catalog.media_play = catalog.media_pause = catalog.media_next = catalog.media_previous = true;
        catalog.power_schemes = {"balanced", "economy"};
    }
    remote::Capabilities capabilities() const override {
        return catalog;
    }
    remote::Snapshot snapshot() const override {
        return state;
    }
    bool execute(remote::Command, remote::TimePoint, remote::Completion complete,
                 remote::DispatchGuard guard) override {
        ++executions;
        if (accepts) {
            pending = std::move(complete);
            dispatch = std::move(guard);
        }
        return accepts;
    }
    bool start() {
        auto guard = std::move(dispatch);
        return guard && guard();
    }
    void finish(remote::Status status) {
        if (dispatch && !start())
            status = remote::Status::Denied;
        auto complete = std::move(pending);
        complete({status, "untrusted-adapter-id", {}});
    }
};
struct Fixture {
    std::shared_ptr<Gateway> gateway{std::make_shared<Gateway>()};
    remote::TimePoint now{};
    remote::Service service{gateway, {}, [this] { return now; }};
    remote::Result result;
    int completions{};
    void enable() {
        service.set_policy({{true, true, true}, {true, true, true}});
    }
    void submit(std::string id, remote::Command command, const remote::Caller &caller = remote::Origin::Mcp) {
        service.submit(caller, std::move(id), std::move(command), now + 5s, [this](remote::Result reply) {
            result = std::move(reply);
            ++completions;
        });
    }
};
void opt_in_and_scope() {
    Fixture fixture;
    require(fixture.service.read(remote::Origin::Mcp).status == remote::Status::Denied,
            "Default read denied");
    fixture.submit("disabled", remote::SetVolume{20});
    require(fixture.result.status == remote::Status::Denied && fixture.gateway->executions == 0,
            "Default command denied");
    fixture.service.set_policy({{true, true}, {}});
    fixture.submit("read-only", remote::SetVolume{20});
    require(fixture.result.status == remote::Status::Denied, "Read permission cannot mutate");
    require(fixture.service.read(remote::Origin::HomeAssistant).status == remote::Status::Denied,
            "Origin policies independent");
    require(!fixture.service.read(remote::Origin::Mcp).snapshot.cpu_percent.value,
            "Missing telemetry must remain missing");
}
void reject_invalid_and_ungranted_requests() {
    Fixture fixture;
    fixture.enable();
    fixture.submit("bad-percent", remote::SetBrightness{101});
    require(fixture.result.status == remote::Status::InvalidRequest, "Range check");
    fixture.submit("missing-scheme", remote::SetPowerScheme{"foreign"});
    require(fixture.result.status == remote::Status::Unsupported, "Enumerated scheme only");
    fixture.submit("shutdown", remote::Shutdown{});
    require(fixture.result.status == remote::Status::Denied, "Shutdown permission required");
    fixture.submit("lock", remote::LockSession{});
    require(fixture.result.status == remote::Status::Denied, "Lock permission required");
    require(fixture.gateway->executions == 0, "Invalid and denied requests never execute");
}
void check_session_grants() {
    Fixture fixture;
    fixture.service.set_policy({{.enabled = true, .read = true, .control = true, .allow_lock = true}, {}});
    fixture.submit("lock-only-shutdown", remote::Shutdown{});
    require(fixture.result.status == remote::Status::Denied, "Lock permission does not grant shutdown");
    fixture.submit("lock-allowed", remote::LockSession{});
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Accepted, "Explicit lock permission honored");
    fixture.service.set_policy(
        {{.enabled = true, .read = true, .control = true, .allow_shutdown = true}, {}});
    fixture.submit("shutdown-only-lock", remote::LockSession{});
    require(fixture.result.status == remote::Status::Denied, "Shutdown permission does not grant lock");
    fixture.submit("shutdown-allowed", remote::Shutdown{});
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Accepted, "Submission must not become confirmation");
}
void check_revoked_media_grant(Fixture &fixture, const remote::Caller &caller) {
    fixture.submit("mcp-next", remote::Media{remote::MediaAction::Next}, caller);
    auto policy = fixture.service.policy();
    policy.mcp_tokens.front().access = {.enabled = true};
    fixture.service.set_policy(std::move(policy));
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.result.status == remote::Status::Denied, "Revoked media grant blocks queued commands");
}

void check_device_grants() {
    using remote::device_permission;
    using remote::Grant;
    Fixture fixture;
    const auto ha = remote::Origin::HomeAssistant;
    const remote::Access volume_only{.enabled = true,
                                     .read = true,
                                     .control = true,
                                     .device_permissions = device_permission(Grant::Volume)};
    const remote::Access media_only{.enabled = true, .device_permissions = device_permission(Grant::Media)};
    const auto digest = std::string(64, 'a');
    const remote::Caller mcp{remote::Origin::Mcp, digest};
    fixture.service.set_policy({{}, volume_only, {{"media", "Media client", digest, media_only}}});
    const auto state = fixture.service.read(ha);
    require(state.capabilities.volume && state.capabilities.mute && !state.capabilities.brightness &&
                !state.capabilities.media_play && state.capabilities.power_schemes.empty(),
            "Home Assistant projects only allowed control capabilities");
    fixture.submit("ha-play", remote::Media{remote::MediaAction::Play}, ha);
    fixture.submit("mcp-mute", remote::SetMute{true}, mcp);
    require(fixture.result.status == remote::Status::Denied && fixture.gateway->executions == 0,
            "Volume and playback do not grant each other");
    fixture.submit("ha-mute", remote::SetMute{true}, ha);
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.result.status == remote::Status::Confirmed, "Volume grant includes mute");
    check_revoked_media_grant(fixture, mcp);
}
void capability_and_identity() {
    Fixture fixture;
    fixture.enable();
    fixture.gateway->catalog.media_next = false;
    fixture.submit("next", remote::Media{remote::MediaAction::Next});
    require(fixture.result.status == remote::Status::Unsupported, "Exact media capability");
    fixture.gateway->catalog.status = remote::Status::Incompatible;
    fixture.submit("incompatible", remote::SetVolume{20});
    require(fixture.result.status == remote::Status::Incompatible, "Incompatible gateway cannot mutate");
    fixture.gateway->catalog.status = remote::Status::Confirmed;
    fixture.submit("volume", remote::SetVolume{20});
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.result.operation_id == "volume", "Authoritative operation correlation");
}
void serialization_and_replay() {
    Fixture fixture;
    fixture.enable();
    fixture.submit("first", remote::SetVolume{20});
    fixture.submit("other", remote::SetBrightness{20});
    require(fixture.result.status == remote::Status::Busy && fixture.gateway->executions == 1,
            "One native operation at a time");
    fixture.gateway->finish(remote::Status::UnknownOutcome);
    fixture.submit("first", remote::SetVolume{30});
    require(fixture.result.status == remote::Status::InvalidRequest && fixture.gateway->executions == 1,
            "Unknown outcome is not replayed");
    fixture.submit("other", remote::SetBrightness{20});
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.result.status == remote::Status::Confirmed, "Rejected busy request was not queued");
}
void timeout_retains_running_slot() {
    Fixture fixture;
    fixture.enable();
    fixture.submit("slow", remote::SetVolume{20});
    require(fixture.gateway->start(), "Eligible command dispatches");
    fixture.now += 6s;
    fixture.service.expire(fixture.now);
    require(fixture.result.status == remote::Status::TimedOut && fixture.completions == 1,
            "Deadline completes observer once");
    fixture.submit("after-timeout", remote::SetBrightness{30});
    require(fixture.result.status == remote::Status::Busy, "Timeout never implies native cancellation");
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.completions == 2, "Late completion must not replay timed out response");
    fixture.submit("after-native-finish", remote::SetBrightness{30});
    fixture.gateway->finish(remote::Status::Confirmed);
    require(fixture.result.status == remote::Status::Confirmed, "Actual completion releases slot");
}
void revoke_queued_command() {
    Fixture fixture;
    const remote::Access power{.enabled = true, .read = true, .control = true, .allow_shutdown = true};
    fixture.service.set_policy({{}, power});
    fixture.submit("before-revocation", remote::Shutdown{}, remote::Origin::HomeAssistant);
    fixture.service.set_policy({{}, {.enabled = true, .read = true, .control = true}});
    fixture.service.set_policy({{}, power});
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Denied, "Restore does not reactivate revoked request");
    fixture.submit("after-restore", remote::Shutdown{}, remote::Origin::HomeAssistant);
    require(fixture.gateway->start(), "Newly authorized command can dispatch");
    fixture.service.set_policy({});
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Accepted, "Revocation does not undo native dispatch");
}
void replace_mcp_token_with_queued_command() {
    Fixture fixture;
    const remote::Caller previous{remote::Origin::Mcp, std::string(64, 'a')};
    const remote::Caller replacement{remote::Origin::Mcp, std::string(64, 'b')};
    remote::Policy policy{
        .mcp = {},
        .home_assistant = {},
        .mcp_tokens = {{"client", "Client", previous.digest, {.enabled = true, .allow_lock = true}}}};
    fixture.service.set_policy(policy);
    fixture.submit("queued-lock", remote::LockSession{}, previous);
    policy.mcp_tokens.front().digest = replacement.digest;
    fixture.service.set_policy(policy);
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Denied, "Replaced token cannot dispatch queued work");
    fixture.submit("queued-lock", remote::LockSession{}, replacement);
    require(fixture.result.status == remote::Status::InvalidRequest,
            "Replacement preserves replay protection");
    fixture.submit("new-lock", remote::LockSession{}, replacement);
    fixture.gateway->finish(remote::Status::Accepted);
    require(fixture.result.status == remote::Status::Accepted, "Replacement retains the lock-only grant");
}
void queued_command_expires() {
    Fixture fixture;
    fixture.enable();
    fixture.submit("queued", remote::SetVolume{20});
    fixture.now += 6s;
    require(!fixture.gateway->start(), "Expired work must not start while waiting for worker");
    fixture.gateway->finish(remote::Status::Denied);
    require(fixture.result.status == remote::Status::TimedOut, "Expired dispatch reports timeout");
}
void late_completion_after_destruction() {
    auto gateway = std::make_shared<Gateway>();
    const auto now = remote::TimePoint{};
    int completions{};
    int clock_reads{};
    auto service = std::make_unique<remote::Service>(gateway, remote::Policy{{true, true, true}, {}}, [&] {
        ++clock_reads;
        return now;
    });
    service->submit(remote::Origin::Mcp, "destroyed", remote::SetVolume{1}, now + 5s,
                    [&](const remote::Result &) { ++completions; });
    service.reset();
    const auto before_late_completion = clock_reads;
    gateway->finish(remote::Status::Confirmed);
    require(completions == 0, "Destroyed owner must not receive callback");
    require(clock_reads == before_late_completion, "Destroyed owner's clock must not be accessed");
}
void expired_and_declined() {
    Fixture fixture;
    fixture.enable();
    fixture.service.submit(remote::Origin::Mcp, "expired", remote::SetVolume{2}, fixture.now,
                           [&](remote::Result result) { fixture.result = std::move(result); });
    require(fixture.result.status == remote::Status::TimedOut && fixture.gateway->executions == 0,
            "Expired request never starts");
    fixture.gateway->accepts = false;
    fixture.submit("declined", remote::SetVolume{20});
    require(fixture.result.status == remote::Status::Unavailable, "Launch failure explicit");
    fixture.submit("declined", remote::SetVolume{20});
    require(fixture.result.status == remote::Status::InvalidRequest && fixture.gateway->executions == 1,
            "Declined command cannot silently retry");
}
} // namespace
int main() {
    opt_in_and_scope();
    reject_invalid_and_ungranted_requests();
    check_session_grants();
    check_device_grants();
    capability_and_identity();
    serialization_and_replay();
    timeout_retains_running_slot();
    revoke_queued_command();
    replace_mcp_token_with_queued_command();
    queued_command_expires();
    late_completion_after_destruction();
    expired_and_declined();
}
