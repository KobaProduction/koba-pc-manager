#pragma once
#include <cstdint>

namespace manager::application::system {
enum class Status : std::uint8_t { Accepted, NotImplemented, Unavailable, Denied, Failed };
// These operations are asynchronous at the OS boundary. Accepted is not confirmed
// lock/shutdown state. Call only after the resident authority authorizes the request.
class SessionControlPort {
  public:
    virtual ~SessionControlPort() = default;
    virtual Status lock() const = 0;
    virtual Status shutdown() const = 0;
};
} // namespace manager::application::system
