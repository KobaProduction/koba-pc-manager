#include "adapters/platform/remote_controls.hpp"
#include <exception>
#include <reason.h>
#include <windows.h>

namespace manager::adapters {
namespace {
using application::system::Status;
struct Close {
    void operator()(void *value) const {
        if (value)
            CloseHandle(value);
    }
};
using Token = std::unique_ptr<void, Close>;
Token duplicate_process_token() {
    HANDLE raw{};
    if (!OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &raw))
        return {};
    const Token process(raw);
    HANDLE duplicate{};
    if (!DuplicateTokenEx(process.get(), TOKEN_IMPERSONATE | TOKEN_QUERY | TOKEN_ADJUST_PRIVILEGES, nullptr,
                          SecurityImpersonation, TokenImpersonation, &duplicate))
        return {};
    return Token(duplicate);
}
bool enable_shutdown(HANDLE token) {
    TOKEN_PRIVILEGES privileges{};
    privileges.PrivilegeCount = 1;
    privileges.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
    if (!LookupPrivilegeValueW(nullptr, L"SeShutdownPrivilege", &privileges.Privileges[0].Luid))
        return false;
    SetLastError(ERROR_SUCCESS);
    return AdjustTokenPrivileges(token, FALSE, &privileges, 0, nullptr, nullptr) &&
           GetLastError() == ERROR_SUCCESS;
}
class ShutdownIdentity {
  public:
    ShutdownIdentity() : shutdown_(duplicate_process_token()) {
        HANDLE previous{};
        if (OpenThreadToken(GetCurrentThread(), TOKEN_IMPERSONATE | TOKEN_QUERY, TRUE, &previous))
            previous_.reset(previous);
        else if (GetLastError() != ERROR_NO_TOKEN)
            return;
        active_ = shutdown_ && enable_shutdown(shutdown_.get()) && SetThreadToken(nullptr, shutdown_.get());
    }
    ~ShutdownIdentity() {
        if (active_ && !SetThreadToken(nullptr, previous_.get()) && !RevertToSelf())
            std::terminate();
    }
    bool active() const {
        return active_;
    }

  private:
    Token shutdown_;
    Token previous_;
    bool active_{};
};
Status failure() {
    const auto error = GetLastError();
    return error == ERROR_ACCESS_DENIED || error == ERROR_PRIVILEGE_NOT_HELD ? Status::Denied
                                                                             : Status::Failed;
}
class NativeSessionControl final : public application::system::SessionControlPort {
  public:
    Status lock() const override {
        return LockWorkStation() ? Status::Accepted : failure();
    }
    Status shutdown() const override {
        const ShutdownIdentity identity;
        if (!identity.active())
            return Status::Denied;
        // No FORCE/FORCEIFHUNG: applications retain the opportunity to preserve work.
        return ExitWindowsEx(EWX_POWEROFF, SHTDN_REASON_MAJOR_APPLICATION | SHTDN_REASON_MINOR_OTHER |
                                               SHTDN_REASON_FLAG_PLANNED)
                   ? Status::Accepted
                   : failure();
    }
};
} // namespace
std::shared_ptr<application::system::SessionControlPort> make_session_control() {
    return std::make_shared<NativeSessionControl>();
}
} // namespace manager::adapters
