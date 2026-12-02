#include "presentation/manager_model.hpp"
#include <QClipboard>
#include <QCryptographicHash>
#include <QGuiApplication>
#include <QJsonArray>
#include <QJsonDocument>
#include <QJsonObject>
#include <QRandomGenerator>
#include <QUrl>
#include <QUuid>
#include <QVariantMap>
#include <array>

namespace manager::presentation {
namespace {
using application::remote_control::all_device_permissions;
using application::remote_control::ConnectionSettings;
using application::remote_control::McpToken;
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
    updated.anonymous = payload.value("anonymous").toBool();
    const auto permissions = payload.value("device_permissions");
    if (!permissions.isUndefined() &&
        (current.device_permissions || permissions.toInt(-1) != all_device_permissions))
        updated.device_permissions = permissions.toInt(-1);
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
QJsonObject token_values(const McpToken &token, bool for_display) {
    QJsonObject values{{"id", QString::fromStdString(token.id)},
                       {"name", QString::fromStdString(token.name)},
                       {"read", token.access.read},
                       {"control", token.access.control},
                       {"allow_lock", token.access.allow_lock},
                       {"allow_shutdown", token.access.allow_shutdown}};
    if (for_display || token.access.device_permissions)
        values.insert("device_permissions", token.access.effective_device_permissions());
    return values;
}
QString serialize_connection(const ConnectionSettings &settings, bool mcp) {
    auto payload = setting_values(settings);
    payload.insert("certificate", QString::fromStdString(settings.certificate));
    payload.insert("private_key", QString::fromStdString(settings.private_key));
    payload.insert("token_digest", QString::fromStdString(settings.token_digest));
    if (settings.device_permissions)
        payload.insert("device_permissions", *settings.device_permissions);
    if (mcp) {
        QJsonArray rows;
        for (const auto &token : settings.tokens) {
            auto row = token_values(token, false);
            row.insert("digest", QString::fromStdString(token.digest));
            rows.append(row);
        }
        payload.insert("anonymous", settings.anonymous);
        payload.insert("tokens", rows);
    }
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
QVariantMap connection_view(const Preferences &preferences, bool mcp) {
    const auto &settings = mcp ? preferences.mcp() : preferences.home_assistant();
    const auto &network = preferences.remote_network();
    auto view = setting_values(settings).toVariantMap();
    view.insert("ready", mcp ? network.mcp_port != 0 : !preferences.home_assistant_fingerprint().isEmpty());
    view.insert("addresses", settings.enabled ? connection_addresses(network, mcp) : QVariantList{});
    view.insert("has_certificate", mcp && settings.enabled && !network.mcp_authority_pem.empty());
    view.insert("revision", revision_text(preferences));
    return view;
}
QString mcp_setup(const QUrl &address, const QString &token) {
    QJsonObject setup{{"type", "http"}, {"url", address.toString(QUrl::FullyEncoded)}};
    if (!token.isEmpty())
        setup.insert("headers", QJsonObject{{"Authorization", QStringLiteral("Bearer ") + token}});
    return QString::fromUtf8(QJsonDocument(setup).toJson(QJsonDocument::Indented));
}
bool copy_text(const QString &text) {
    if (text.isEmpty())
        return false;
    QGuiApplication::clipboard()->setText(text);
    return true;
}
std::string token_digest(const QString &token) {
    return QCryptographicHash::hash(token.toLatin1(), QCryptographicHash::Sha256).toHex().toStdString();
}
void update_mcp_permissions(McpToken &entry, const QVariantMap &values) {
    entry.access.read = values.value("read").toBool();
    entry.access.allow_lock = values.value("allow_lock").toBool();
    entry.access.allow_shutdown = values.value("allow_shutdown").toBool();
    entry.access.device_permissions = QJsonValue::fromVariant(values.value("device_permissions")).toInt(-1);
    entry.access.control = false;
}
McpToken *edit_mcp_token(std::vector<McpToken> &tokens, const QString &id, const QVariantMap &values,
                         const QString &new_token) {
    auto entry = std::ranges::find(tokens, id.toStdString(), &McpToken::id);
    if (id.isEmpty()) {
        tokens.emplace_back();
        entry = tokens.end() - 1;
        entry->id = QUuid::createUuid().toString(QUuid::Id128).toStdString();
        entry->access = application::remote_control::default_mcp_token_access();
    } else if (entry == tokens.end()) {
        return nullptr;
    }
    if (values.contains("name"))
        entry->name = values.value("name").toString().trimmed().toStdString();
    if (values.contains("device_permissions"))
        update_mcp_permissions(*entry, values);
    if (!new_token.isEmpty())
        entry->digest = token_digest(new_token);
    return &*entry;
}
} // namespace

QVariantList ManagerModel::mcpTokenViews() const {
    QVariantList rows;
    for (const auto &token : preferences_.mcp().tokens) {
        auto view = token_values(token, true).toVariantMap();
        if (token.id == "legacy" && token.name == "Legacy connection")
            view.insert("name", tr("Legacy connection"));
        const auto issued = issued_mcp_tokens_.find(token.id);
        view.insert("can_copy", issued != issued_mcp_tokens_.end() && issued->second.digest == token.digest);
        rows.append(view);
    }
    return rows;
}
QVariantMap ManagerModel::homeAssistant() const {
    auto view = connection_view(preferences_, false);
    const auto &settings = preferences_.home_assistant();
    const auto &issued = issued_home_assistant_code_;
    const auto fingerprint = preferences_.home_assistant_fingerprint();
    const bool can_pair = settings.enabled && !issued.value.isEmpty() &&
                          settings.token_digest == issued.digest && !fingerprint.isEmpty();
    view.insert("allow_lock", settings.control && settings.allow_lock);
    view.insert("allow_shutdown", settings.control && settings.allow_shutdown);
    view.insert("device_permissions", settings.device_permissions.value_or(all_device_permissions));
    view.insert("pairing_code",
                can_pair ? QStringLiteral("rmb2.%1.%2").arg(issued.value, fingerprint) : QString{});
    return view;
}
QVariantMap ManagerModel::mcp() const {
    auto view = connection_view(preferences_, true);
    const auto &settings = preferences_.mcp();
    view.insert("anonymous", settings.anonymous);
    view.insert("tokens", mcpTokenViews());
    view.insert("can_add_token", settings.tokens.size() < application::remote_control::maximum_mcp_tokens);
    return view;
}
bool ManagerModel::checkRemoteRevision(const QString &revision) {
    if (revision != revision_text(preferences_)) {
        emit errorOccurred(tr("Settings have changed. Try again."));
        return false;
    }
    return true;
}
bool ManagerModel::saveRemoteConnection(bool forMcp, const QVariantMap &settings, const QString &revision) {
    if (!checkRemoteRevision(revision))
        return false;
    const auto &current = forMcp ? preferences_.mcp() : preferences_.home_assistant();
    const auto &other = forMcp ? preferences_.home_assistant() : preferences_.mcp();
    auto proposed = settings_from_map(settings, current);
    if (!forMcp)
        proposed.control = true;
    if (!forMcp && proposed.enabled && current.token_digest.empty())
        proposed.token_digest = token_digest(generate_token());
    const bool valid_pair = forMcp ? valid_connections(other, proposed) : valid_connections(proposed, other);
    if (!valid_pair) {
        emit errorOccurred(tr("Select a valid port. Enabled connections require different ports."));
        return false;
    }
    return persistRemoteConnection(forMcp, proposed);
}
bool ManagerModel::persistRemoteConnection(bool for_mcp, const ConnectionSettings &settings) {
    if (!preferences_.set_remote_connection(for_mcp, serialize_connection(settings, for_mcp))) {
        emit errorOccurred(tr("Could not save preferences."));
        return false;
    }
    emit changed();
    return true;
}
bool ManagerModel::copyRemoteConnection(bool forMcp, int index) const {
    return forMcp ? copyMcpSetup({}, index) : copy_text(homeAssistant().value("pairing_code").toString());
}
bool ManagerModel::saveMcpToken(const QString &id, const QVariantMap &values, bool rotate,
                                const QString &revision) {
    if (!checkRemoteRevision(revision))
        return false;
    auto settings = preferences_.mcp();
    if (!settings.enabled || settings.anonymous)
        return false;
    const auto token = id.isEmpty() || rotate ? generate_token() : QString{};
    const auto *entry = edit_mcp_token(settings.tokens, id, values, token);
    if (!entry || !valid_mcp(settings)) {
        emit errorOccurred(tr("Enter a valid connection name and check the connection limit."));
        return false;
    }
    if (!persistRemoteConnection(true, settings))
        return false;
    if (!token.isEmpty())
        cacheMcpToken(settings.tokens, *entry, token);
    return true;
}
void ManagerModel::cacheMcpToken(const std::vector<McpToken> &tokens, const McpToken &entry,
                                 const QString &token) {
    std::erase_if(issued_mcp_tokens_, [&](const auto &cached) {
        return std::ranges::find(tokens, cached.first, &McpToken::id) == tokens.end();
    });
    issued_mcp_tokens_.insert_or_assign(entry.id, IssuedToken{token, entry.digest});
    emit changed();
}
bool ManagerModel::revokeMcpToken(const QVariantMap &request) {
    if (!checkRemoteRevision(request.value("revision").toString()))
        return false;
    auto settings = preferences_.mcp();
    if (!settings.enabled || settings.anonymous)
        return false;
    const auto key = request.value("id").toString().toStdString();
    if (std::erase_if(settings.tokens, [&](const auto &entry) { return entry.id == key; }) != 1)
        return false;
    return persistRemoteConnection(true, settings);
}
bool ManagerModel::copyMcpSetup(const QString &id, int addressIndex) const {
    const auto &settings = preferences_.mcp();
    if (!settings.enabled || addressIndex < 0)
        return false;
    const auto entries = connection_addresses(preferences_.remote_network(), true);
    const auto address = entries.value(addressIndex).toMap().value("address").toString();
    if (address.isEmpty())
        return false;
    if (settings.anonymous)
        return id.isEmpty() && copy_text(mcp_setup(QUrl(address), {}));
    const auto key = id.toStdString();
    const auto entry = std::ranges::find(settings.tokens, key, &McpToken::id);
    const auto issued = issued_mcp_tokens_.find(key);
    return entry != settings.tokens.end() && issued != issued_mcp_tokens_.end() &&
           issued->second.digest == entry->digest &&
           copy_text(mcp_setup(QUrl(address), issued->second.value));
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
void ManagerModel::setHomeAssistantPairingOpen(bool open) {
    preferences_.set_home_assistant_pairing_open(open);
    if (!open && !issued_home_assistant_code_.value.isEmpty()) {
        issued_home_assistant_code_ = {};
        emit changed();
    }
}
void ManagerModel::generateHomeAssistantPairingCode() {
    if (!preferences_.home_assistant().enabled || preferences_.home_assistant_fingerprint().isEmpty())
        return;
    const auto code = generate_token();
    if (!preferences_.issue_home_assistant_pairing_code(token_digest(code))) {
        emit errorOccurred(tr("Could not save preferences."));
        return;
    }
    issued_home_assistant_code_ = {code, preferences_.home_assistant().token_digest};
    emit changed();
}
} // namespace manager::presentation
