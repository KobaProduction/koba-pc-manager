#include "adapters/integration/remote_gateway.hpp"
#include <QCoreApplication>
#include <QEventLoop>
#include <QPointer>
#include <QThread>
#include <QTimer>
#include <atomic>
#include <functional>
#include <future>
#include <iostream>

namespace {
namespace remote = manager::application::remote_control;
bool permitted() {
    return true;
}
using Brightness = manager::application::display::Brightness;
using BrightnessStatus = manager::application::display::BrightnessStatus;
class BrightnessFake final : public manager::application::display::BrightnessPort {
  public:
    std::shared_future<void> read_gate;
    std::shared_future<void> write_gate;
    mutable std::atomic<int> reads{}, writes{};
    mutable std::atomic<bool> gui_read{};
    bool mismatch{};
    Brightness read() const override {
        ++reads;
        gui_read = QThread::currentThread() == QCoreApplication::instance()->thread();
        if (read_gate.valid())
            read_gate.wait();
        return {BrightnessStatus::Ready, 42};
    }
    Brightness set(unsigned int percent) override {
        ++writes;
        if (write_gate.valid())
            write_gate.wait();
        return {BrightnessStatus::Ready, mismatch ? 17U : percent};
    }
};
class MediaFake final : public manager::application::media::ControlPort {
  public:
    manager::application::media::Status execute(manager::application::media::Command) const override {
        return manager::application::media::Status::Accepted;
    }
};
class Loop {
  public:
    QEventLoop event;
    bool expired{};
    Loop() {
        QTimer::singleShot(2000, &event, [&] {
            expired = true;
            event.quit();
        });
    }
    bool run() {
        event.exec();
        return !expired;
    }
};
bool asynchronous_snapshot(QThreadPool &workers) {
    const auto port = std::make_shared<BrightnessFake>();
    std::promise<void> release;
    port->read_gate = release.get_future().share();
    manager::adapters::RemoteGateway gateway({.brightness = port}, workers);
    if (gateway.capabilities().brightness || port->reads != 0)
        return false;
    Loop loop;
    QObject::connect(&gateway, &manager::adapters::RemoteGateway::changed, &loop.event, &QEventLoop::quit);
    gateway.refresh();
    const bool rejected_overlap =
        !gateway.execute(remote::SetBrightness{50}, {}, [](const remote::Result &) {}, permitted);
    QTimer::singleShot(0, &loop.event, [&] { release.set_value(); });
    if (!loop.run() || !rejected_overlap || port->gui_read || port->reads != 1)
        return false;
    return gateway.capabilities().brightness && gateway.snapshot().brightness.value == 42 &&
           gateway.snapshot().brightness.observed_at_ms > 0 && port->reads == 1;
}
remote::Result apply(manager::adapters::RemoteGateway &gateway, remote::Command command) {
    Loop loop;
    remote::Result result;
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    if (!gateway.execute(
            std::move(command), deadline,
            [&](remote::Result value) {
                result = std::move(value);
                loop.event.quit();
            },
            permitted) ||
        !loop.run())
        return {remote::Status::TimedOut, {}, {}};
    return result;
}
bool completion_semantics(QThreadPool &workers) {
    const auto port = std::make_shared<BrightnessFake>();
    const auto media = std::make_shared<MediaFake>();
    manager::adapters::RemoteGateway gateway({.brightness = port, .media = media, .media_commands = true},
                                             workers);
    if (apply(gateway, remote::SetBrightness{50}).status != remote::Status::Confirmed ||
        gateway.snapshot().brightness.value != 50)
        return false;
    port->mismatch = true;
    if (apply(gateway, remote::SetBrightness{90}).status != remote::Status::UnknownOutcome ||
        gateway.snapshot().brightness.value != 17)
        return false;
    return apply(gateway, remote::Media{remote::MediaAction::Pause}).status == remote::Status::Accepted &&
           !gateway.snapshot().playback.value && port->writes == 2;
}
bool destruction_keeps_completion(QThreadPool &workers) {
    auto port = std::make_shared<BrightnessFake>();
    std::promise<void> release;
    port->write_gate = release.get_future().share();
    auto gateway = std::make_unique<manager::adapters::RemoteGateway>(
        manager::adapters::RemoteDependencies{.brightness = port}, workers);
    Loop loop;
    int completions{};
    remote::Status status{};
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    const bool accepted = gateway->execute(
        remote::SetBrightness{60}, deadline,
        [&](const remote::Result &result) {
            ++completions;
            status = result.status;
            loop.event.quit();
        },
        permitted);
    const bool rejected =
        !gateway->execute(remote::SetBrightness{80}, deadline, [](const remote::Result &) {}, permitted);
    gateway.reset();
    QTimer::singleShot(0, &loop.event, [&] { release.set_value(); });
    return accepted && rejected && loop.run() && completions == 1 && status == remote::Status::Confirmed &&
           port->writes == 1;
}
auto report_completion(Loop &loop, remote::Status &status, std::function<void()> before_quit = {}) {
    const QPointer<QEventLoop> event(&loop.event);
    return [event, &status, before_quit = std::move(before_quit)](const remote::Result &result) {
        if (!event)
            return;
        status = result.status;
        if (before_quit)
            before_quit();
        event->quit();
    };
}

bool revoked_dispatch_skips_native_work(QThreadPool &workers) {
    const auto port = std::make_shared<BrightnessFake>();
    manager::adapters::RemoteGateway gateway({.brightness = port}, workers);
    Loop loop;
    remote::Status status{};
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    const bool accepted = gateway.execute(remote::SetBrightness{60}, deadline,
                                          report_completion(loop, status), [] { return false; });
    return accepted && loop.run() && status == remote::Status::Denied && port->writes == 0;
}
bool reentrant_destruction(QThreadPool &workers, bool from_change_signal) {
    const auto port = std::make_shared<BrightnessFake>();
    auto gateway = std::make_unique<manager::adapters::RemoteGateway>(
        manager::adapters::RemoteDependencies{.brightness = port}, workers);
    Loop loop;
    const std::function<void()> destroy = [&gateway] { gateway.reset(); };
    if (from_change_signal)
        QObject::connect(gateway.get(), &manager::adapters::RemoteGateway::changed, &loop.event, destroy);
    remote::Status status{};
    const auto deadline = std::chrono::steady_clock::now() + std::chrono::seconds(1);
    auto completed = report_completion(loop, status, from_change_signal ? std::function<void()>{} : destroy);
    if (!gateway->execute(remote::SetBrightness{60}, deadline, std::move(completed), permitted))
        return false;
    // Leave a pending refresh so the completion must handle the lost owner.
    gateway->refresh();
    return loop.run() && !gateway && status == remote::Status::Confirmed && port->writes == 1 &&
           port->reads == 0;
}
} // namespace
int main(int argc, char **argv) {
    QCoreApplication application(argc, argv);
    QThreadPool workers;
    workers.setMaxThreadCount(2);
    const bool passed = asynchronous_snapshot(workers) && completion_semantics(workers) &&
                        destruction_keeps_completion(workers) &&
                        revoked_dispatch_skips_native_work(workers) && reentrant_destruction(workers, true) &&
                        reentrant_destruction(workers, false);
    if (!passed)
        std::cerr << "Remote gateway async/lifetime contract failed\n";
    return passed ? 0 : 1;
}
