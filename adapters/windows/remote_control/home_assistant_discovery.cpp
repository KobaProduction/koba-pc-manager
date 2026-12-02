#include "adapters/remote_control/home_assistant_discovery.hpp"
#include <QElapsedTimer>
#include <QNetworkDatagram>
#include <QTimer>
#include <QUdpSocket>
#include <QVariant>
#include <QtEndian>
#include <algorithm>
#include <optional>
#include <utility>

namespace manager::adapters::remote_control {
namespace {
constexpr quint16 mdns_port = 5353;
constexpr quint32 record_ttl = 120;
constexpr auto announcement_interval_ms = 1000;
const QHostAddress mdns_group(QStringLiteral("224.0.0.251"));
const QByteArray service("_redmibook._tcp.local");

void append16(QByteArray &packet, quint16 value) {
    const auto wire = qToBigEndian(value);
    packet.append(reinterpret_cast<const char *>(&wire), sizeof(wire));
}
void append32(QByteArray &packet, quint32 value) {
    const auto wire = qToBigEndian(value);
    packet.append(reinterpret_cast<const char *>(&wire), sizeof(wire));
}
quint16 read16(const QByteArray &packet, qsizetype offset) {
    return qFromBigEndian<quint16>(packet.constData() + offset);
}
QByteArray wire_name(const QByteArray &name) {
    QByteArray wire;
    for (const auto &label : name.split('.')) {
        wire.append(static_cast<char>(label.size()));
        wire.append(label);
    }
    wire.append('\0');
    return wire;
}
struct NameReader {
    const QByteArray &packet;
    qsizetype position;
    std::optional<qsizetype> next{};
    QByteArray value{};

    bool follow_pointer(quint8 prefix) {
        if (position >= packet.size())
            return false;
        const auto target = ((prefix & 0x3F) << 8) | static_cast<quint8>(packet[position++]);
        if (target >= position - 2)
            return false;
        if (!next)
            next = position;
        position = target;
        return true;
    }
    bool append_label(quint8 length) {
        if (length > 63 || position + length > packet.size() || value.size() + length >= 253)
            return false;
        if (!value.isEmpty())
            value.append('.');
        value.append(packet.constData() + position, length);
        position += length;
        return true;
    }
    QByteArray read(qsizetype &offset) {
        for (int step = 0; step < 32 && position < packet.size(); ++step) {
            const auto length = static_cast<quint8>(packet[position++]);
            if (length == 0) {
                offset = next.value_or(position);
                return value.toLower();
            }
            const auto valid = (length & 0xC0) == 0xC0 ? follow_pointer(length) : append_label(length);
            if (!valid)
                return {};
        }
        return {};
    }
};
QByteArray read_name(const QByteArray &packet, qsizetype &offset) {
    return NameReader{packet, offset}.read(offset);
}
enum class RecordType : quint8 { Address = 1, Pointer = 12, Text = 16, Service = 33 };

void append_record(QByteArray &packet, const QByteArray &name, RecordType type, quint32 ttl,
                   const QByteArray &data, bool cache_flush) {
    packet += wire_name(name);
    append16(packet, static_cast<quint16>(type));
    append16(packet, cache_flush ? 0x8001 : 1);
    append32(packet, ttl);
    append16(packet, static_cast<quint16>(data.size()));
    packet += data;
}
void append_txt(QByteArray &packet, const QByteArray &entry) {
    if (entry.size() <= 255) {
        packet.append(static_cast<char>(entry.size()));
        packet.append(entry);
    }
}

struct Announcement {
    QByteArray instance;
    QByteArray host;
    QByteArray txt;
    quint32 ipv4;
    quint16 port;

    QByteArray response(quint32 ttl, const QByteArray &query = {}, qsizetype questions_end = 12) const {
        const bool legacy = !query.isEmpty();
        QByteArray packet;
        append16(packet, legacy ? read16(query, 0) : 0);
        append16(packet, 0x8400); // response, authoritative
        append16(packet, legacy ? read16(query, 4) : 0);
        append16(packet, 4);
        append16(packet, 0);
        append16(packet, 0);
        if (legacy)
            packet.append(query.constData() + 12, questions_end - 12);
        append_records(packet, ttl, !legacy);
        return packet;
    }

    void append_records(QByteArray &packet, quint32 ttl, bool cache_flush) const {
        append_record(packet, service, RecordType::Pointer, ttl, wire_name(instance), false);
        QByteArray srv;
        append16(srv, 0);
        append16(srv, 0);
        append16(srv, port);
        srv += wire_name(host);
        append_record(packet, instance, RecordType::Service, ttl, srv, cache_flush);
        append_record(packet, instance, RecordType::Text, ttl, txt, cache_flush);
        QByteArray address;
        append32(address, ipv4);
        append_record(packet, host, RecordType::Address, ttl, address, cache_flush);
    }

    bool matches(const QByteArray &name, quint16 type) const {
        return (name == service && (type == 12 || type == 255)) ||
               (name == instance && (type == 16 || type == 33 || type == 255)) ||
               (name == host && (type == 1 || type == 255));
    }
};

struct Query {
    qsizetype questions_end{};
    bool matches{};
};
Query inspect_query(const QByteArray &packet, const Announcement &announcement) {
    if (packet.size() < 12 || (read16(packet, 2) & 0xF800) != 0 || read16(packet, 4) > 16)
        return {};
    Query query{12, false};
    for (int i = 0; i < read16(packet, 4); ++i) {
        const auto name = read_name(packet, query.questions_end);
        if (name.isEmpty() || query.questions_end + 4 > packet.size())
            return {};
        const auto type = read16(packet, query.questions_end);
        const auto group = read16(packet, query.questions_end + 2) & 0x7FFF;
        query.questions_end += 4;
        query.matches |= group == 1 && announcement.matches(name, type);
    }
    return query;
}

Announcement make_announcement(const QString &id, const DiscoveryLink &link, const QString &name,
                               quint16 port) {
    const auto alias = "rmb-" + id.toLatin1().left(12) + '-' + QByteArray::number(link.interface.index());
    QByteArray txt;
    append_txt(txt, "id=" + id.toLatin1());
    append_txt(txt, "name=" + name.toUtf8());
    return {alias + '.' + service, alias + ".local", std::move(txt), link.address.toIPv4Address(), port};
}

class Responder {
  public:
    Responder(DiscoveryLink link, Announcement announcement)
        : link_(std::move(link)), announcement_(std::move(announcement)) {}
    ~Responder() {
        if (socket_.state() == QAbstractSocket::BoundState)
            send(announcement_.response(0), mdns_group, mdns_port);
    }
    bool start() {
        if (!socket_.bind(QHostAddress::AnyIPv4, mdns_port,
                          QAbstractSocket::ShareAddress | QAbstractSocket::ReuseAddressHint) ||
            !socket_.joinMulticastGroup(mdns_group, link_.interface)) {
            qWarning("Home Assistant multicast startup failed on interface %d: %s", link_.interface.index(),
                     qPrintable(socket_.errorString()));
            socket_.close();
            return false;
        }
        socket_.setMulticastInterface(link_.interface);
        socket_.setSocketOption(QAbstractSocket::MulticastTtlOption, 255);
        socket_.setSocketOption(QAbstractSocket::MulticastLoopbackOption, 1);
        if (!send(announcement_.response(record_ttl), mdns_group, mdns_port)) {
            qWarning("Home Assistant multicast announcement failed on interface %d: %s",
                     link_.interface.index(), qPrintable(socket_.errorString()));
            socket_.close();
            return false;
        }
        last_multicast_.start();
        QTimer::singleShot(announcement_interval_ms, Qt::PreciseTimer, &socket_,
                           [this] { repeat_announcement(); });
        QObject::connect(&socket_, &QUdpSocket::readyRead, &socket_, [this] { receive(); });
        return true;
    }
    const DiscoveryLink &link() const {
        return link_;
    }

  private:
    void repeat_announcement() {
        startup_announcing_ = false;
        if (send(announcement_.response(record_ttl), mdns_group, mdns_port))
            last_multicast_.restart();
        else
            qWarning("Home Assistant multicast reannouncement failed on interface %d: %s",
                     link_.interface.index(), qPrintable(socket_.errorString()));
    }
    bool send(const QByteArray &packet, const QHostAddress &destination, quint16 port) {
        return socket_.writeDatagram(packet, destination, port) == packet.size();
    }
    void receive() {
        for (int i = 0; i < 32 && socket_.hasPendingDatagrams(); ++i)
            answer(socket_.receiveDatagram(1400));
        if (socket_.hasPendingDatagrams())
            QMetaObject::invokeMethod(&socket_, [this] { receive(); }, Qt::QueuedConnection);
    }
    void answer(const QNetworkDatagram &datagram) {
        if ((datagram.interfaceIndex() != 0 &&
             datagram.interfaceIndex() != static_cast<uint>(link_.interface.index())) ||
            !datagram.senderAddress().isInSubnet(link_.address, link_.prefix))
            return;
        const auto data = datagram.data();
        const auto query = inspect_query(data, announcement_);
        if (!query.matches)
            return;
        if (datagram.senderPort() == mdns_port) {
            if (!startup_announcing_ && last_multicast_.hasExpired(announcement_interval_ms) &&
                send(announcement_.response(record_ttl), mdns_group, mdns_port))
                last_multicast_.restart();
        } else if (!last_legacy_reply_.isValid() || last_legacy_reply_.hasExpired(200)) {
            if (send(announcement_.response(10, data, query.questions_end), datagram.senderAddress(),
                     static_cast<quint16>(datagram.senderPort())))
                last_legacy_reply_.start();
        }
    }

    DiscoveryLink link_;
    Announcement announcement_;
    QElapsedTimer last_multicast_;
    QElapsedTimer last_legacy_reply_;
    bool startup_announcing_ = true;
    QUdpSocket socket_;
};
} // namespace

struct HomeAssistantDiscovery::State {
    QString device_id;
    QString device_name;
    quint16 port{};
    std::vector<std::unique_ptr<Responder>> responders{};
};
HomeAssistantDiscovery::HomeAssistantDiscovery(QString device_id, QString device_name)
    : state_(std::make_unique<State>(State{std::move(device_id), std::move(device_name)})) {}
HomeAssistantDiscovery::~HomeAssistantDiscovery() = default;
void HomeAssistantDiscovery::set_port(quint16 port, std::span<const DiscoveryLink> links) {
    if (std::exchange(state_->port, port) != port || port == 0)
        state_->responders.clear();
    if (port == 0)
        return;
    std::erase_if(state_->responders, [links](const auto &responder) {
        return std::ranges::find(links, responder->link()) == links.end();
    });
    for (const auto &link : links) {
        const auto exists = std::ranges::any_of(
            state_->responders, [&link](const auto &responder) { return responder->link() == link; });
        if (exists)
            continue;
        auto responder = std::make_unique<Responder>(
            link, make_announcement(state_->device_id, link, state_->device_name, port));
        if (responder->start())
            state_->responders.push_back(std::move(responder));
    }
}
} // namespace manager::adapters::remote_control
