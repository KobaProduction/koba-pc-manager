#include "adapters/platform/remote_controls.hpp"
#include <optional>
#include <windows.h>

namespace manager::adapters {
namespace {
using application::media::Command;
using application::media::Status;
std::optional<WORD> app_command(Command command) {
    switch (command) {
    case Command::Play:
        return WORD{APPCOMMAND_MEDIA_PLAY};
    case Command::Pause:
        return WORD{APPCOMMAND_MEDIA_PAUSE};
    case Command::PlayPause:
        return WORD{APPCOMMAND_MEDIA_PLAY_PAUSE};
    case Command::Next:
        return WORD{APPCOMMAND_MEDIA_NEXTTRACK};
    case Command::Previous:
        return WORD{APPCOMMAND_MEDIA_PREVIOUSTRACK};
    }
    return {};
}
Status dispatch(WORD command) {
    const HWND shell = GetShellWindow();
    if (!shell)
        return Status::Unavailable;
    DWORD_PTR handled{};
    SetLastError(ERROR_SUCCESS);
    const auto sent = SendMessageTimeoutW(shell, WM_APPCOMMAND, reinterpret_cast<WPARAM>(shell),
                                          static_cast<LPARAM>(MAKELONG(0, command)),
                                          SMTO_ABORTIFHUNG | SMTO_BLOCK, 1000, &handled);
    if (sent != 0)
        return handled != 0 ? Status::Accepted : Status::Unavailable;
    const auto error = GetLastError();
    if (error == ERROR_ACCESS_DENIED)
        return Status::Denied;
    return error == ERROR_TIMEOUT ? Status::TimedOut : Status::Failed;
}
class NativeMedia final : public application::media::ControlPort {
  public:
    Status execute(Command command) const override {
        const auto native = app_command(command);
        return native ? dispatch(*native) : Status::InvalidValue;
    }
};
} // namespace
std::shared_ptr<application::media::ControlPort> make_media_control() {
    return std::make_shared<NativeMedia>();
}
} // namespace manager::adapters
