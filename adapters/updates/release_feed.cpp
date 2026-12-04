#include "adapters/updates/release_feed.hpp"
#include "adapters/updates/github_client.hpp"
#include "application/updates/release_identity.hpp"

namespace manager::adapters {
namespace {
QString asset_url(const QJsonArray &assets, const QString &name) {
    for (const auto &asset : assets) {
        const auto metadata = asset.toObject();
        const QUrl url(metadata.value(QStringLiteral("browser_download_url")).toString());
        if (metadata.value(QStringLiteral("name")).toString() == name && url.fileName() == name &&
            trusted_release_url(url)) {
            return url.toString();
        }
    }
    return {};
}
} // namespace

QString release_asset(const QJsonObject &object, const application::ReleaseVersion &version,
                      const QString &target) {
    const auto assets = object.value(QStringLiteral("assets")).toArray();
    for (const auto &name : application::package_asset_names(version, target.toStdString())) {
        if (name.empty())
            break;
        const auto url = asset_url(assets, QString::fromStdString(name));
        if (!url.isEmpty())
            return url;
    }
    return {};
}
application::UpdateResult decode_releases(const QJsonArray &releases, const QString &target) {
    application::UpdateResult result;
    std::optional<application::ReleaseIdentity> latest;
    for (const auto &entry : releases) {
        const auto release = decode_release(entry.toObject(), target);
        const auto identity = application::release_identity(release.version);
        if (identity && (!latest || *identity > *latest)) {
            latest = identity;
            result = release;
        }
    }
    return result;
}
} // namespace manager::adapters
