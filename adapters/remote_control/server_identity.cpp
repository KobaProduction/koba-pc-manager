#include "adapters/remote_control/server_identity.hpp"
#include <QDateTime>
#include <QDir>
#include <QFile>
#include <QHostAddress>
#include <QJsonDocument>
#include <QJsonObject>
#include <QSaveFile>
#include <QSslKey>
#include <QSslSocket>
#include <QtEndian>
#include <array>
#include <mbedtls/ctr_drbg.h>
#include <mbedtls/entropy.h>
#include <mbedtls/oid.h>
#include <mbedtls/pk.h>
#include <mbedtls/rsa.h>
#include <mbedtls/x509_crt.h>

namespace manager::adapters::remote_control {
namespace {
constexpr auto maximum_identity = 16384;
constexpr std::size_t maximum_hosts = 32;
constexpr auto owner_access = QFileDevice::ReadOwner | QFileDevice::WriteOwner;
constexpr auto ha_subject = "CN=RedmiBook Manager";
constexpr auto mcp_authority_subject = "CN=RedmiBook Manager MCP";
constexpr auto mcp_server_subject = "CN=RedmiBook Manager MCP Server";

struct CertificateRequest {
    const char *subject;
    const char *issuer;
    QByteArray issuer_key{};
    std::vector<std::string> hosts{};
    bool authority{};
};

struct IpNames {
    std::array<std::array<unsigned char, 4>, maximum_hosts> bytes{};
    std::array<mbedtls_x509_san_list, maximum_hosts> entries{};

    bool prepare(const std::vector<std::string> &hosts) {
        if (hosts.empty() || hosts.size() > maximum_hosts)
            return false;
        for (std::size_t i = 0; i < hosts.size(); ++i) {
            const QHostAddress address(QString::fromStdString(hosts[i]));
            if (address.protocol() != QAbstractSocket::IPv4Protocol || address.toIPv4Address() == 0)
                return false;
            qToBigEndian(address.toIPv4Address(), bytes[i].data());
            auto &entry = entries[i];
            entry.node.type = MBEDTLS_X509_SAN_IP_ADDRESS;
            entry.node.san.unstructured_name.len = bytes[i].size();
            entry.node.san.unstructured_name.p = bytes[i].data();
            entry.next = i + 1 < hosts.size() ? &entries[i + 1] : nullptr;
        }
        return true;
    }
};

struct IdentityWriter {
    mbedtls_entropy_context entropy{};
    mbedtls_ctr_drbg_context random{};
    mbedtls_pk_context key{};
    mbedtls_pk_context issuer_key{};
    mbedtls_x509write_cert certificate{};

    IdentityWriter() {
        mbedtls_entropy_init(&entropy);
        mbedtls_ctr_drbg_init(&random);
        mbedtls_pk_init(&key);
        mbedtls_pk_init(&issuer_key);
        mbedtls_x509write_crt_init(&certificate);
    }
    ~IdentityWriter() {
        mbedtls_x509write_crt_free(&certificate);
        mbedtls_pk_free(&issuer_key);
        mbedtls_pk_free(&key);
        mbedtls_ctr_drbg_free(&random);
        mbedtls_entropy_free(&entropy);
    }
    IdentityWriter(const IdentityWriter &) = delete;
    IdentityWriter &operator=(const IdentityWriter &) = delete;

    bool prepare_key() {
        return mbedtls_ctr_drbg_seed(&random, mbedtls_entropy_func, &entropy, nullptr, 0) == 0 &&
               mbedtls_pk_setup(&key, mbedtls_pk_info_from_type(MBEDTLS_PK_RSA)) == 0 &&
               mbedtls_rsa_gen_key(mbedtls_pk_rsa(key), mbedtls_ctr_drbg_random, &random, 2048, 65537) == 0;
    }

    bool prepare_issuer(const QByteArray &pem) {
        if (pem.isEmpty()) {
            mbedtls_x509write_crt_set_issuer_key(&certificate, &key);
            return true;
        }
        const auto *bytes = reinterpret_cast<const unsigned char *>(pem.constData());
        if (mbedtls_pk_parse_key(&issuer_key, bytes, static_cast<std::size_t>(pem.size()) + 1, nullptr, 0,
                                 mbedtls_ctr_drbg_random, &random) != 0)
            return false;
        mbedtls_x509write_crt_set_issuer_key(&certificate, &issuer_key);
        return true;
    }

    bool extensions(const CertificateRequest &request) {
        if (request.authority)
            return mbedtls_x509write_crt_set_basic_constraints(&certificate, 1, 0) == 0 &&
                   mbedtls_x509write_crt_set_key_usage(&certificate, MBEDTLS_X509_KU_KEY_CERT_SIGN) == 0 &&
                   mbedtls_x509write_crt_set_subject_key_identifier(&certificate) == 0;
        if (request.hosts.empty())
            return true;
        IpNames names;
        unsigned char server_auth[] = MBEDTLS_OID_SERVER_AUTH;
        const mbedtls_asn1_sequence usage{{MBEDTLS_ASN1_OID, sizeof(server_auth) - 1, server_auth}, nullptr};
        return names.prepare(request.hosts) &&
               mbedtls_x509write_crt_set_subject_alternative_name(&certificate, names.entries.data()) == 0 &&
               mbedtls_x509write_crt_set_basic_constraints(&certificate, 0, -1) == 0 &&
               mbedtls_x509write_crt_set_key_usage(&certificate, MBEDTLS_X509_KU_DIGITAL_SIGNATURE |
                                                                     MBEDTLS_X509_KU_KEY_ENCIPHERMENT) == 0 &&
               mbedtls_x509write_crt_set_ext_key_usage(&certificate, &usage) == 0 &&
               mbedtls_x509write_crt_set_authority_key_identifier(&certificate) == 0;
    }

    bool prepare_certificate(const CertificateRequest &request) {
        const auto now = QDateTime::currentDateTimeUtc();
        const auto start = now.addDays(-1).toString(QStringLiteral("yyyyMMddHHmmss")).toLatin1();
        const auto expiry = request.hosts.empty() ? now.addYears(10) : now.addDays(30);
        const auto end = expiry.toString(QStringLiteral("yyyyMMddHHmmss")).toLatin1();
        std::array<unsigned char, 16> serial{};
        mbedtls_x509write_crt_set_subject_key(&certificate, &key);
        mbedtls_x509write_crt_set_md_alg(&certificate, MBEDTLS_MD_SHA256);
        return prepare_issuer(request.issuer_key) &&
               mbedtls_ctr_drbg_random(&random, serial.data(), serial.size()) == 0 &&
               mbedtls_x509write_crt_set_serial_raw(&certificate, serial.data(), serial.size()) == 0 &&
               mbedtls_x509write_crt_set_subject_name(&certificate, request.subject) == 0 &&
               mbedtls_x509write_crt_set_issuer_name(&certificate, request.issuer) == 0 &&
               mbedtls_x509write_crt_set_validity(&certificate, start.constData(), end.constData()) == 0 &&
               extensions(request);
    }

    QJsonObject write(const CertificateRequest &request) {
        std::array<unsigned char, 4096> key_pem{};
        std::array<unsigned char, 4096> cert_pem{};
        if (!prepare_key() || !prepare_certificate(request) ||
            mbedtls_pk_write_key_pem(&key, key_pem.data(), key_pem.size()) != 0 ||
            mbedtls_x509write_crt_pem(&certificate, cert_pem.data(), cert_pem.size(), mbedtls_ctr_drbg_random,
                                      &random) != 0)
            return {};
        return {{"certificate", QString::fromLatin1(reinterpret_cast<const char *>(cert_pem.data()))},
                {"key", QString::fromLatin1(reinterpret_cast<const char *>(key_pem.data()))}};
    }
};

QSslConfiguration decode(const QJsonObject &object) {
    const auto certificate = QSslCertificate::fromData(object.value("certificate").toString().toLatin1());
    const QSslKey key(object.value("key").toString().toLatin1(), QSsl::Rsa);
    if (certificate.isEmpty() || key.isNull())
        return {};
    auto tls = QSslConfiguration::defaultConfiguration();
    tls.setLocalCertificateChain(certificate);
    tls.setPrivateKey(key);
    tls.setProtocol(QSsl::TlsV1_2OrLater);
    tls.setPeerVerifyMode(QSslSocket::VerifyNone);
    return tls;
}

bool save_identity(const QString &path, const QJsonObject &object) {
    QSaveFile file(path);
    const auto payload = QJsonDocument(object).toJson(QJsonDocument::Compact);
    return file.open(QIODevice::WriteOnly) && file.setPermissions(owner_access) &&
           file.write(payload) == payload.size() && file.commit();
}

QSslConfiguration load_or_create(const QString &path, const CertificateRequest &request) {
    QFile file(path);
    if (file.exists()) {
        if (!file.open(QIODevice::ReadOnly) || file.size() > maximum_identity)
            return {};
        return decode(QJsonDocument::fromJson(file.read(maximum_identity)).object());
    }
    const auto identity = IdentityWriter{}.write(request);
    const auto tls = decode(identity);
    return !tls.isNull() && save_identity(path, identity) ? tls : QSslConfiguration{};
}
} // namespace

QSslConfiguration load_or_create_identity(const QString &directory) {
    const auto path = QDir(directory).filePath(QStringLiteral("home-assistant-identity.json"));
    return load_or_create(path, {.subject = ha_subject, .issuer = ha_subject});
}

McpLanIdentity make_mcp_lan_identity(const QString &directory, const std::vector<std::string> &hosts) {
    if (hosts.empty() || hosts.size() > maximum_hosts)
        return {};
    const auto path = QDir(directory).filePath(QStringLiteral("mcp-lan-authority.json"));
    const auto authority = load_or_create(
        path, {.subject = mcp_authority_subject, .issuer = mcp_authority_subject, .authority = true});
    if (authority.isNull() || authority.localCertificate().expiryDate() <= QDateTime::currentDateTimeUtc())
        return {};
    const auto leaf = IdentityWriter{}.write({.subject = mcp_server_subject,
                                              .issuer = mcp_authority_subject,
                                              .issuer_key = authority.privateKey().toPem(),
                                              .hosts = hosts});
    const auto tls = decode(leaf);
    return tls.isNull() ? McpLanIdentity{} : McpLanIdentity{tls, authority.localCertificate().toPem()};
}
} // namespace manager::adapters::remote_control
