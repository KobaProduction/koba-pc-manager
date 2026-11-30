#include "adapters/remote_control/server_identity.hpp"
#include <QCoreApplication>
#include <QCryptographicHash>
#include <QSslKey>
#include <QTemporaryDir>
#include <iostream>

int main(int argc, char **argv) {
    QCoreApplication application(argc, argv);
    const QTemporaryDir directory;
    if (!directory.isValid())
        return 1;
    using manager::adapters::remote_control::load_or_create_identity;
    const auto first = load_or_create_identity(directory.path());
    const auto reloaded = load_or_create_identity(directory.path());
    if (first.localCertificate().isNull() || first.privateKey().isNull() ||
        reloaded.localCertificate() != first.localCertificate() ||
        reloaded.privateKey() != first.privateKey() ||
        first.localCertificate().digest(QCryptographicHash::Sha256).size() != 32) {
        std::cerr << "Home Assistant identity was not created and reloaded\n";
        return 1;
    }
    return 0;
}
