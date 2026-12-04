#include "adapters/updates/download_job.hpp"
#include "adapters/updates/github_client.hpp"
#include <QCryptographicHash>
#include <QDir>
#include <QEventLoop>
#include <QNetworkAccessManager>
#include <QNetworkReply>
#include <QSaveFile>
#include <QTimer>
#include <algorithm>

namespace manager::adapters {
namespace {
constexpr std::uint64_t maximum_package = 256ULL * 1024 * 1024;
bool package_filename(const QString &name) {
    return (name.startsWith(QStringLiteral("KobaPCManager-")) ||
            name.startsWith(QStringLiteral("RedmibookManager-"))) &&
           !name.contains(QLatin1Char('/')) && !name.contains(QLatin1Char('\\')) &&
           (name.endsWith(QStringLiteral(".exe")) || name.endsWith(QStringLiteral(".deb")));
}
bool valid_digest(const std::string &digest) {
    return digest.size() == 64 && std::ranges::all_of(digest, [](char value) {
               return (value >= '0' && value <= '9') || (value >= 'a' && value <= 'f');
           });
}
} // namespace
bool valid_package(const application::UpdateResult &release) {
    const QUrl url(QString::fromStdString(release.download_url));
    return release.state == application::UpdateState::Available && trusted_release_url(url) &&
           url.path().contains(QStringLiteral("/releases/download/")) && package_filename(url.fileName()) &&
           release.download_size > 0 && release.download_size <= maximum_package &&
           valid_digest(release.download_sha256);
}
DownloadedPackage download_package(const application::UpdateResult &release, const QString &directory,
                                   const std::shared_ptr<DownloadProgress> &progress) {
    QNetworkAccessManager network;
    return fetch_package(release, directory, progress, network);
}
} // namespace manager::adapters
