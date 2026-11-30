#include "apps/session/remote_tls.hpp"
#include <QDir>
#include <QFile>
#include <QSslCertificate>
#include <QSslKey>
#include <QSslSocket>

namespace manager::session {
namespace {
constexpr qint64 maximum_pem = 128LL * 1024;
QByteArray file_bytes(const std::string &path) {
    const auto name = QDir::fromNativeSeparators(QString::fromStdString(path));
    if (!QDir::isAbsolutePath(name) || name.startsWith(QStringLiteral("//")))
        return {};
    QFile file(name);
    return file.open(QIODevice::ReadOnly) ? file.read(maximum_pem + 1) : QByteArray{};
}
QSslKey private_key(const QByteArray &pem) {
    const QSslKey rsa(pem, QSsl::Rsa);
    return rsa.isNull() ? QSslKey(pem, QSsl::Ec) : rsa;
}
} // namespace
QSslConfiguration load_remote_tls(const application::remote_control::ConnectionSettings &settings) {
    const auto certificate = file_bytes(settings.certificate);
    const auto key = file_bytes(settings.private_key);
    if (certificate.size() > maximum_pem || key.size() > maximum_pem)
        return {};
    auto tls = QSslConfiguration::defaultConfiguration();
    tls.setLocalCertificateChain(QSslCertificate::fromData(certificate, QSsl::Pem));
    tls.setPrivateKey(private_key(key));
    tls.setPeerVerifyMode(QSslSocket::VerifyNone); // Server authenticates clients with their scoped token.
    return tls;
}
} // namespace manager::session
