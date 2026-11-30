#include "apps/session/remote_runtime.hpp"
#include "adapters/integration/remote_gateway.hpp"
#include "adapters/local_api/preference_authority.hpp"
#include "adapters/platform/battery.hpp"
#include "adapters/platform/firmware_controls.hpp"
#include "adapters/platform/power_controls.hpp"
#include "adapters/platform/power_scheme.hpp"
#include "adapters/platform/remote_controls.hpp"
#include "adapters/platform/runtime.hpp"
#include "adapters/remote_control/interface_addresses.hpp"
#include "adapters/remote_control/mcp_dispatcher.hpp"
#include "adapters/remote_control/mcp_http_server.hpp"
#include "adapters/remote_control/server_identity.hpp"
#include "adapters/remote_control/websocket_server.hpp"
#include "application/runtime/build_identity.hpp"
#include "apps/session/remote_tls.hpp"
#include "presentation/common/preferences.hpp"
#include <QCryptographicHash>
#include <QDateTime>
#include <QFutureWatcher>
#include <QHostInfo>
#include <QSslKey>
#include <QSysInfo>
#include <QtConcurrentRun>
#include <algorithm>

namespace manager::session {
namespace {
namespace app = application::remote_control;
namespace net = adapters::remote_control;
#ifdef Q_OS_WIN
app::Status core_readiness() {
    const auto reply = adapters::NativeDiagnostic{}.probe();
    if (!reply.connected)
        return app::Status::Unavailable;
    const bool compatible = reply.version == application::build_identity::version &&
                            reply.build == application::build_identity::payload;
    return compatible ? app::Status::Confirmed : app::Status::Incompatible;
}
#endif
adapters::RemoteDependencies dependencies() {
    using namespace adapters;
    return {
        .brightness = make_brightness(),
        .performance = make_core_performance_control(),
        .schemes = make_power_schemes(),
        .battery = make_battery_telemetry(),
        .volume = make_volume(),
        .media = make_media_control(),
        .session = make_session_control(),
        .system = make_system_telemetry(),
#ifdef Q_OS_WIN
        .media_commands = true,
        .session_commands = true,
        .write_readiness = core_readiness,
#endif
    };
}
QString device_identity(const QString &directory) {
    auto device = QSysInfo::machineUniqueId();
    if (device.isEmpty())
        device = QHostInfo::localHostName().toUtf8();
    return QString::fromLatin1(
        QCryptographicHash::hash(device + '\0' + directory.toUtf8(), QCryptographicHash::Sha256).toHex());
}
app::Access access_for(const app::ConnectionSettings &settings) {
    return {settings.enabled, settings.read, settings.control, settings.allow_lock, settings.allow_shutdown};
}
QByteArray verifier(const app::ConnectionSettings &settings) {
    return QByteArray::fromHex(QByteArray::fromStdString(settings.token_digest));
}
QSslConfiguration prepare_ha_tls(const app::ConnectionSettings &settings, const QString &directory) {
    if (!settings.certificate.empty() && !settings.private_key.empty()) {
        const auto legacy = load_remote_tls(settings);
        if (!legacy.localCertificate().isNull() && !legacy.privateKey().isNull())
            return legacy;
    }
    return net::load_or_create_identity(directory);
}
class CredentialLoader final : public QObject {
  public:
    using Start = std::function<void(const app::ConnectionSettings &, const QSslConfiguration &)>;
    CredentialLoader(QThreadPool &workers, QString directory, Start start)
        : workers_(workers), directory_(std::move(directory)), start_(std::move(start)) {
        connect(&pending_, &QFutureWatcher<QSslConfiguration>::finished, this, &CredentialLoader::finish);
    }
    bool configure(app::ConnectionSettings settings) {
        if (settings == settings_)
            return false;
        settings_ = std::move(settings);
        ++revision_;
        return true;
    }
    void prepare() {
        if (loading_ || !settings_.enabled || !app::valid(settings_))
            return;
        loading_ = true;
        loading_revision_ = revision_;
        pending_.setFuture(QtConcurrent::run(&workers_, [settings = settings_, directory = directory_] {
            return prepare_ha_tls(settings, directory);
        }));
    }

  private:
    QThreadPool &workers_;
    QString directory_;
    Start start_;
    QFutureWatcher<QSslConfiguration> pending_;
    app::ConnectionSettings settings_;
    std::uint64_t revision_{};
    std::uint64_t loading_revision_{};
    bool loading_{};
    void finish() {
        loading_ = false;
        if (!settings_.enabled || !app::valid(settings_))
            return;
        if (loading_revision_ == revision_)
            start_(settings_, pending_.result());
        else
            prepare();
    }
};
struct NetworkScan {
    std::vector<app::InterfaceAddress> addresses;
    std::vector<std::string> hosts;
    std::optional<net::McpLanIdentity> issued;
    bool checked_lan{};
};

NetworkScan scan_interfaces(const QString &directory, bool lan, const std::vector<std::string> &certified) {
    NetworkScan scan{
        .addresses = net::read_interface_addresses(), .hosts = {}, .issued = {}, .checked_lan = lan};
    if (!lan)
        return scan;
    for (const auto &address : scan.addresses)
        scan.hosts.push_back(address.ipv4);
    std::ranges::sort(scan.hosts);
    if (!scan.hosts.empty() && scan.hosts != certified)
        scan.issued = net::make_mcp_lan_identity(directory, scan.hosts);
    return scan;
}
} // namespace

struct RemoteRuntime::State {
    presentation::Preferences &preferences;
    adapters::PreferenceAuthority &authority;
    QThreadPool &workers;
    QString directory;
    QString identity;
    std::shared_ptr<adapters::RemoteGateway> gateway;
    std::shared_ptr<app::Service> service;
    net::McpDispatcher dispatcher;
    std::unique_ptr<net::WebSocketServer> ha_server;
    std::unique_ptr<net::McpHttpServer> mcp_server;
    CredentialLoader ha_credentials;
    app::ConnectionSettings mcp_settings;
    app::NetworkStatus network;
    net::McpLanIdentity lan_identity;
    std::vector<std::string> lan_hosts;
    QFutureWatcher<NetworkScan> network_watcher;
    bool scanning{};

    State(presentation::Preferences &source, const QString &path, QThreadPool &pool,
          adapters::PreferenceAuthority &owner)
        : preferences(source), authority(owner), workers(pool), directory(path),
          identity(device_identity(path)),
          gateway(std::make_shared<adapters::RemoteGateway>(dependencies(), workers)),
          service(std::make_shared<app::Service>(gateway)), dispatcher(service),
          ha_credentials(workers, directory,
                         [this](const auto &settings, const auto &tls) { start_ha(settings, tls); }) {
        QObject::connect(&network_watcher, &QFutureWatcher<NetworkScan>::finished, &network_watcher,
                         [this] { finish_network_scan(); });
    }

    bool wants_lan() const {
        return mcp_settings.enabled && mcp_settings.lan;
    }
    bool cert_current() const {
        const auto renewal = QDateTime::currentDateTimeUtc().addDays(1);
        return !lan_identity.tls.isNull() && lan_identity.tls.localCertificate().expiryDate() > renewal;
    }
    void inspect_network() {
        if (scanning || !authority.owns_authority() || (!ha_server && !wants_lan()))
            return;
        scanning = true;
        network_watcher.setFuture(QtConcurrent::run(
            &workers, [path = directory, lan = wants_lan(),
                       certified = cert_current() ? lan_hosts : std::vector<std::string>{}] {
                return scan_interfaces(path, lan, certified);
            }));
    }
    void publish_network() {
        network.home_assistant_port = ha_server ? ha_server->port() : 0;
        network.mcp_port = mcp_server ? mcp_server->port() : 0;
        const bool exposing_lan = wants_lan() && network.mcp_port != 0;
        network.mcp_authority_pem = exposing_lan ? lan_identity.authority_pem.toStdString() : std::string{};
        for (auto &address : network.addresses)
            address.serves_mcp = exposing_lan && std::ranges::binary_search(lan_hosts, address.ipv4);
        authority.set_remote_network(network);
    }
    void reconcile_lan(NetworkScan &result) {
        if (result.issued && !result.issued->tls.isNull()) {
            lan_identity = std::move(*result.issued);
            lan_hosts = std::move(result.hosts);
            stop_mcp();
            start_mcp(mcp_settings);
        } else if (!result.checked_lan) {
            inspect_network();
        } else if (result.hosts.empty()) {
            stop_mcp();
        } else if (!mcp_server && result.hosts == lan_hosts && cert_current()) {
            start_mcp(mcp_settings);
        }
    }

    void finish_network_scan() {
        auto result = network_watcher.result();
        scanning = false;
        network.addresses = std::move(result.addresses);
        if (wants_lan())
            reconcile_lan(result);
        publish_network();
    }

    void grant(app::Origin origin, app::Access access) {
        auto current = service->policy();
        (origin == app::Origin::HomeAssistant ? current.home_assistant : current.mcp) = access;
        service->set_policy(current);
    }
    void start_ha(const app::ConnectionSettings &settings, const QSslConfiguration &tls) {
        auto server = std::make_unique<net::WebSocketServer>(service, verifier(settings), identity,
                                                             QStringLiteral("RedmiBook Manager"));
        if (!server->listen(QHostAddress::AnyIPv4, static_cast<quint16>(settings.port), tls)) {
            qWarning("Home Assistant listener could not start: %s", qPrintable(server->error_string()));
            return;
        }
        ha_server = std::move(server);
        auto access = access_for(settings);
        access.allow_lock = settings.control && settings.allow_lock;
        access.allow_shutdown = settings.control && settings.allow_shutdown;
        access.control = access.enabled;
        grant(app::Origin::HomeAssistant, access);
        authority.set_home_assistant_fingerprint(
            QString::fromLatin1(tls.localCertificate().digest(QCryptographicHash::Sha256).toHex()));
        publish_network();
        inspect_network();
        gateway->refresh();
    }
    void start_mcp(const app::ConnectionSettings &settings) {
        auto server = std::make_unique<net::McpHttpServer>(dispatcher, verifier(settings));
        const auto port = static_cast<quint16>(settings.port);
        const bool listening =
            settings.lan ? server->listen_lan(port, lan_identity.tls, lan_hosts) : server->listen_local(port);
        if (!listening) {
            qWarning("MCP listener could not start: %s", qPrintable(server->error_string()));
            return;
        }
        mcp_server = std::move(server);
        grant(app::Origin::Mcp, access_for(settings));
        publish_network();
        gateway->refresh();
    }
    void stop_mcp() {
        grant(app::Origin::Mcp, {});
        mcp_server.reset();
    }
    void update_ha(app::ConnectionSettings settings) {
        if (!ha_credentials.configure(std::move(settings)))
            return;
        grant(app::Origin::HomeAssistant, {});
        ha_server.reset();
        authority.set_home_assistant_fingerprint({});
        publish_network();
        ha_credentials.prepare();
    }
    void update_mcp(const app::ConnectionSettings &settings) {
        if (settings == mcp_settings)
            return;
        mcp_settings = settings;
        stop_mcp();
        if (settings.enabled && app::valid(settings) &&
            (!settings.lan || (cert_current() && !lan_hosts.empty())))
            start_mcp(settings);
        publish_network();
        inspect_network();
    }
};

RemoteRuntime::RemoteRuntime(presentation::Preferences &preferences, const QString &directory,
                             QThreadPool &workers, adapters::PreferenceAuthority &authority)
    : state_(std::make_unique<State>(preferences, directory, workers, authority)) {
    connect(&preferences, &presentation::Preferences::changed, this, &RemoteRuntime::configure);
    connect(&preferences, &presentation::Preferences::connectionChanged, this, &RemoteRuntime::configure);
    connect(state_->gateway.get(), &adapters::RemoteGateway::changed, this, [this] {
        if (state_->ha_server)
            state_->ha_server->publish();
    });
    configure();
}
RemoteRuntime::~RemoteRuntime() {
    state_->service->set_policy({});
}
void RemoteRuntime::configure() {
    const auto &preferences = state_->preferences;
    const bool owns_connections = preferences.available() && state_->authority.owns_authority();
    state_->update_ha(owns_connections ? preferences.home_assistant() : app::ConnectionSettings{});
    state_->update_mcp(owns_connections ? preferences.mcp() : app::ConnectionSettings{});
}
void RemoteRuntime::refresh() {
    state_->inspect_network();
    state_->publish_network();
    if (state_->ha_server || state_->mcp_server)
        state_->gateway->refresh();
}
} // namespace manager::session
