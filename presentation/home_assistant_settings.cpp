#include "presentation/manager_model.hpp"
#include <QClipboard>
#include <QCryptographicHash>
#include <QDesktopServices>
#include <QGuiApplication>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRandomGenerator>
#include <QUrl>
#include <QUrlQuery>
#include <QVariantMap>
#include <array>

namespace manager::presentation {
namespace {
using application::remote_control::ConnectionSettings;
using application::remote_control::NetworkStatus;

QString generate_token() {
    std::array<quint32, 8> random{};
    QRandomGenerator::system()->fillRange(random.data(), random.size());
    const QByteArray bytes(reinterpret_cast<const char *>(random.data()), sizeof(random));
    return QString::fromLatin1(
        bytes.toBase64(QByteArray::Base64UrlEncoding | QByteArray::OmitTrailingEquals));
}
ConnectionSettings settings_from_map(const QVariantMap &values, const ConnectionSettings &current) {
    auto updated = current;
    const auto payload = QJsonObject::fromVariantMap(values);
    updated.enabled = payload.value("enabled").toBool();
    updated.read = payload.value("read").toBool();
    updated.control = payload.value("control").toBool();
    updated.allow_lock = payload.value("allow_lock").toBool();
    updated.allow_shutdown = payload.value("allow_shutdown").toBool();
    updated.port = payload.value("port").toInt(-1);
    updated.lan = payload.value("lan").toBool();
    return updated;
}
QJsonObject setting_values(const ConnectionSettings &settings) {
    return {{QStringLiteral("enabled"), settings.enabled},
            {QStringLiteral("read"), settings.read},
            {QStringLiteral("control"), settings.control},
            {QStringLiteral("allow_lock"), settings.allow_lock},
            {QStringLiteral("allow_shutdown"), settings.allow_shutdown},
            {QStringLiteral("port"), settings.port},
            {QStringLiteral("lan"), settings.lan}};
}
QString serialize_connection(const ConnectionSettings &settings) {
    auto payload = setting_values(settings);
    payload.insert("certificate", QString::fromStdString(settings.certificate));
    payload.insert("private_key", QString::fromStdString(settings.private_key));
    payload.insert("token_digest", QString::fromStdString(settings.token_digest));
    return QString::fromUtf8(QJsonDocument(payload).toJson(QJsonDocument::Compact));
}
QString revision_text(const Preferences &preferences) {
    return QString::number(static_cast<qulonglong>(preferences.revision()));
}
QVariantList connection_addresses(const NetworkStatus &network, bool mcp) {
    const int port = mcp ? network.mcp_port : network.home_assistant_port;
    if (port == 0)
        return {};
    if (mcp && network.mcp_authority_pem.empty())
        return {QVariantMap{{"name", QString{}},
                            {"address", QStringLiteral("http://127.0.0.1:%1/mcp").arg(port)}}};
    QVariantList addresses;
    for (const auto &entry : network.addresses) {
        if (mcp && !entry.serves_mcp)
            continue;
        const auto host = QString::fromStdString(entry.ipv4);
        const auto address = mcp ? QStringLiteral("https://%1:%2/mcp").arg(host).arg(port) : host;
        addresses.append(QVariantMap{{"name", QString::fromStdString(entry.name)}, {"address", address}});
    }
    return addresses;
}
QString mcp_setup(const QUrl &address, const QString &token) {
    const QJsonObject auth{{"Authorization", QStringLiteral("Bearer ") + token}};
    const QJsonObject setup{
        {"type", "http"}, {"url", address.toString(QUrl::FullyEncoded)}, {"headers", auth}};
    return QString::fromUtf8(QJsonDocument(setup).toJson(QJsonDocument::Indented));
}
QUrl server_origin(QString address) {
    address = address.trimmed();
    if (!address.contains(QStringLiteral("://")))
        address.prepend(QStringLiteral("http://"));
    const QUrl url(address, QUrl::StrictMode);
    if (!url.isValid() || url.host().isEmpty() || !url.userInfo().isEmpty() || url.hasQuery() ||
        url.hasFragment() || url.port() == 0 ||
        (url.scheme() != QStringLiteral("http") && url.scheme() != QStringLiteral("https")))
        return {};
    return url.adjusted(QUrl::RemovePath);
}
bool copy_text(const QString &text) {
    if (text.isEmpty())
        return false;
    QGuiApplication::clipboard()->setText(text);
    return true;
}
} // namespace

QVariantMap ManagerModel::remoteConnection(bool for_mcp) const {
    const auto &settings = for_mcp ? preferences_.mcp() : preferences_.home_assistant();
    const auto &issued = for_mcp ? issued_mcp_token_ : issued_home_assistant_token_;
    const auto &network = preferences_.remote_network();
    const bool ready = for_mcp ? network.mcp_port != 0 : !preferences_.home_assistant_fingerprint().isEmpty();
    const bool token_accepted = !issued.value.isEmpty() && settings.token_digest == issued.digest;
    auto view = setting_values(settings).toVariantMap();
    view.insert("ready", ready);
    view.insert("can_copy", ready && token_accepted);
    if (!for_mcp) {
        const auto fingerprint = preferences_.home_assistant_fingerprint();
        view.insert("server", preferences_.home_assistant_url());
        view.insert("allow_lock", settings.control && settings.allow_lock);
        view.insert("allow_shutdown", settings.control && settings.allow_shutdown);
        view.insert("pairing_code", settings.enabled && ready && token_accepted
                                        ? QStringLiteral("rmb1.%1.%2").arg(issued.value, fingerprint)
                                        : QString{});
    }
    view.insert("addresses", settings.enabled ? connection_addresses(network, for_mcp) : QVariantList{});
    view.insert("has_certificate", for_mcp && settings.enabled && !network.mcp_authority_pem.empty());
    view.insert("revision", revision_text(preferences_));
    return view;
}
QVariantMap ManagerModel::homeAssistant() const {
    return remoteConnection(false);
}
QVariantMap ManagerModel::mcp() const {
    return remoteConnection(true);
}
bool ManagerModel::saveRemoteConnection(bool forMcp, const QVariantMap &settings, bool rotate,
                                        const QString &revision) {
    if (revision != revision_text(preferences_)) {
        emit errorOccurred(tr("Settings have changed. Try again."));
        return false;
    }
    const auto &current = forMcp ? preferences_.mcp() : preferences_.home_assistant();
    const auto &other = forMcp ? preferences_.home_assistant() : preferences_.mcp();
    auto proposed = settings_from_map(settings, current);
    if (!forMcp)
        proposed.control = true;
    const auto token =
        rotate || (proposed.enabled && current.token_digest.empty()) ? generate_token() : QString{};
    if (!token.isEmpty())
        proposed.token_digest =
            QCryptographicHash::hash(token.toLatin1(), QCryptographicHash::Sha256).toHex().toStdString();
    const bool valid_pair = forMcp ? valid_connections(other, proposed) : valid_connections(proposed, other);
    if (!valid_pair) {
        emit errorOccurred(tr("Select a valid port. Enabled connections require different ports."));
        return false;
    }
    return persistRemoteConnection(forMcp, proposed, (forMcp || rotate) ? token : QString{});
}
bool ManagerModel::persistRemoteConnection(bool for_mcp, const ConnectionSettings &settings,
                                           const QString &token) {
    if (!preferences_.set_remote_connection(for_mcp, serialize_connection(settings))) {
        emit errorOccurred(tr("Could not save preferences."));
        return false;
    }
    auto &issued = for_mcp ? issued_mcp_token_ : issued_home_assistant_token_;
    if (!token.isEmpty())
        issued = {token, settings.token_digest};
    emit changed();
    return true;
}
bool ManagerModel::copyRemoteConnection(bool forMcp, int index) const {
    if (!forMcp)
        return copy_text(homeAssistant().value("pairing_code").toString());
    const auto view = mcp();
    if (!view.value("enabled").toBool() || !view.value("can_copy").toBool())
        return false;
    const auto address = view.value("addresses").toList().value(index).toMap().value("address").toString();
    return !address.isEmpty() && copy_text(mcp_setup(QUrl(address), issued_mcp_token_.value));
}
void ManagerModel::copyRemoteAddress(bool forMcp, int index) const {
    const auto &settings = forMcp ? preferences_.mcp() : preferences_.home_assistant();
    if (!settings.enabled)
        return;
    const auto addresses = connection_addresses(preferences_.remote_network(), forMcp);
    const auto address = addresses.value(index).toMap().value("address").toString();
    if (!address.isEmpty())
        QGuiApplication::clipboard()->setText(address);
}
void ManagerModel::copyMcpCertificate() const {
    const auto &pem = preferences_.remote_network().mcp_authority_pem;
    if (preferences_.mcp().enabled && !pem.empty())
        QGuiApplication::clipboard()->setText(QString::fromStdString(pem));
}
bool ManagerModel::openHomeAssistant(const QString &server) {
    auto url = server_origin(server);
    if (url.isEmpty()) {
        emit errorOccurred(tr("Enter the address of your Home Assistant server."));
        return false;
    }
    const auto origin = url.toString(QUrl::FullyEncoded);
    if (origin != preferences_.home_assistant_url() && !preferences_.set_home_assistant_url(origin)) {
        emit errorOccurred(tr("Could not save preferences."));
        return false;
    }
    url.setPath(QStringLiteral("/config/integrations/dashboard/add"));
    QUrlQuery query;
    query.addQueryItem(QStringLiteral("domain"), QStringLiteral("redmibook_manager"));
    url.setQuery(query);
    if (QDesktopServices::openUrl(url))
        return true;
    emit errorOccurred(tr("Could not open Home Assistant in the browser."));
    return false;
}
} // namespace manager::presentation
