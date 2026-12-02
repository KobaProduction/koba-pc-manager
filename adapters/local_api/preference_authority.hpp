#pragma once
#include "adapters/local_api/preference_channel.hpp"
#include <QLockFile>
#include <functional>
#include <memory>

namespace manager::adapters {
// Each session hosts its own input/OSD runtime. Exactly one of them owns the
// shared per-user preference role; all sessions consume its same IPC feed.
class PreferenceAuthority final : public QObject {
  public:
    PreferenceAuthority(QString directory, QString endpoint,
                        std::function<application::presets::Catalog()> starter_catalog = {});
    ~PreferenceAuthority() override;
    PreferenceClient &client() {
        return client_;
    }
    void set_home_assistant_fingerprint(QString fingerprint) {
        if (server_)
            server_->set_home_assistant_fingerprint(std::move(fingerprint));
    }
    void set_remote_network(application::remote_control::NetworkStatus network) {
        if (server_)
            server_->set_remote_network(std::move(network));
    }
    bool home_assistant_pairing_open() const {
        return server_ && server_->home_assistant_pairing_open();
    }
    void observe_home_assistant_pairing(std::function<void()> changed);
    bool redeem_home_assistant_code(const QByteArray &code_digest, const QByteArray &token_digest) {
        return server_ && server_->redeem_home_assistant_code(code_digest, token_digest);
    }
    application::remote_control::HomeAssistantSettings home_assistant_settings() const;
    bool owns_authority() const {
        return server_ != nullptr;
    }

  private:
    QString directory_;
    QString endpoint_;
    QLockFile ownership_;
    std::unique_ptr<UiPreferenceStore> store_;
    std::unique_ptr<PreferenceServer> server_;
    PreferenceClient client_;
    std::function<void()> pairing_changed_;
    QTimer takeover_;
    std::function<application::presets::Catalog()> starter_catalog_;
    QFutureWatcher<application::presets::Catalog> starter_watcher_;
    void claim();
};
} // namespace manager::adapters
