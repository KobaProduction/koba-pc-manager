#include "presentation/about_model.hpp"
#include "application/runtime/build_identity.hpp"
#include <QFile>
#include <QtConcurrentRun>
namespace manager::presentation {
QString AboutModel::productName() const {
    return QString::fromLatin1(application::build_identity::product_name);
}

AboutModel::AboutModel(std::shared_ptr<const application::DeviceProfilePort> source, Preferences &preferences)
    : AboutModel(application::DeviceProfile{.status = application::ProfileReadStatus::Failed}, preferences) {
    loading_ = true;
    deadline_.setSingleShot(true);
    connect(&deadline_, &QTimer::timeout, this, [this] {
        loading_ = false;
        emit textsChanged();
    });
    connect(&watcher_, &QFutureWatcher<application::DeviceProfile>::finished, this,
            &AboutModel::completeProfile);
    deadline_.start(10000);
    watcher_.setFuture(QtConcurrent::run([source = std::move(source)] { return source->read(); }));
}
void AboutModel::completeProfile() {
    if (!loading_)
        return; // A deadline does not cancel the native read or release its owned source.
    deadline_.stop();
    loading_ = false;
    try {
        profile_ = watcher_.result();
    } catch (...) {
        profile_.status = application::ProfileReadStatus::Failed;
    }
    emit profileChanged();
    emit textsChanged();
}
QString AboutModel::profileStatus() const {
    if (loading_)
        return tr("Reading device information…");
    if (demo()) {
        return tr("Sample data, not detected hardware.");
    }
    switch (profile_.status) {
    case application::ProfileReadStatus::Available:
        return tr("Reported by SMBIOS. Hardware controls require separate compatibility verification.");
    case application::ProfileReadStatus::NotImplemented:
        return tr("Device identification is not implemented on this platform.");
    case application::ProfileReadStatus::Failed:
        return tr("Device identification failed. Hardware controls remain unavailable.");
    }
    return {};
}
QString AboutModel::mitTranslation() const {
    return tr(R"MIT(MIT License

Copyright (c) 2026 Koba Production

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.)MIT");
}

QString AboutModel::licenseText(int index, bool original) const {
    if (index == 0 && !original) {
        return mitTranslation();
    }
    const QString path = index == 0   ? QStringLiteral(":/licenses/LICENSE")
                         : index == 1 ? QStringLiteral(":/licenses/packaging/licenses/Qt/LGPL-3.0-only.txt")
                                      : QStringLiteral(":/licenses/packaging/THIRD_PARTY_NOTICES.md");
    QFile file(path);
    if (!file.open(QIODevice::ReadOnly)) {
        return tr("License text is unavailable.");
    }
    auto text = QString::fromUtf8(file.readAll());
    if (index == 1) {
        QFile gpl(QStringLiteral(":/licenses/packaging/licenses/Qt/GPL-3.0-only.txt"));
        if (!gpl.open(QIODevice::ReadOnly)) {
            return tr("License text is unavailable.");
        }
        text += QStringLiteral("\n\n") + QString::fromUtf8(gpl.readAll());
    }
    return text.replace(QStringLiteral("\r\n"), QStringLiteral("\n"));
}
} // namespace manager::presentation
