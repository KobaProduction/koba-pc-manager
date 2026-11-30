#pragma once
#include <QObject>
#include <memory>

class QThreadPool;

namespace manager::adapters {
class PreferenceAuthority;
}

namespace manager::presentation {
class Preferences;
}

namespace manager::session {
class RemoteRuntime final : public QObject {
  public:
    RemoteRuntime(presentation::Preferences &preferences, const QString &directory, QThreadPool &workers,
                  adapters::PreferenceAuthority &authority);
    ~RemoteRuntime() override;
    void refresh();

  private:
    struct State;
    void configure();
    std::unique_ptr<State> state_;
};
} // namespace manager::session
