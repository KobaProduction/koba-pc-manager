#include "apps/desktop/ui_contract_smoke.hpp"
#include "apps/desktop/popup_smoke.hpp"
#include "apps/desktop/preview_presets.hpp"
#include "presentation/device_controls_model.hpp"
#include "presentation/presets/presets_model.hpp"
#include <QApplication>
#include <QDebug>
#include <QKeyEvent>
#include <QMetaProperty>
#include <QMouseEvent>
#include <QQuickItem>
#include <QQuickWindow>
#include <QTimer>
#include <array>

namespace manager::desktop {
namespace {
QQuickItem *find_item(QQuickItem *item, const QString &name) {
    if (item->objectName() == name) {
        return item;
    }
    for (auto *child : item->childItems()) {
        if (auto *found = find_item(child, name)) {
            return found;
        }
    }
    return nullptr;
}

bool check_language(const QQmlApplicationEngine &engine, const QString &expected) {
    if (engine.rootObjects().size() != 1) {
        return false;
    }
    const auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    if (window == nullptr) {
        return false;
    }
    const auto *label = find_item(window->contentItem(), QStringLiteral("navigation4"));
    const auto *status = find_item(window->contentItem(), QStringLiteral("updateStatus"));
    const auto expected_status = expected == QStringLiteral("Settings")
                                     ? QStringLiteral("Not checked yet.")
                                     : QStringLiteral("Ещё не проверялись.");
    qInfo() << "Language contract" << expected;
    return label != nullptr && label->property("text").toString() == expected && status != nullptr &&
           status->property("text").toString() == expected_status;
}

bool save_screenshot(const QQmlApplicationEngine &engine, const QString &path) {
    if (path.isEmpty()) {
        return true;
    }
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    return window != nullptr && window->grabWindow().save(path);
}

bool scene_colors(const QQmlApplicationEngine &engine, bool dark) {
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *control = find_item(window->contentItem(), QStringLiteral("languageSelector"));
    if (control == nullptr) {
        return false;
    }
    const auto image = window->grabWindow();
    if (image.isNull()) {
        return false;
    }
    const auto point = control->mapToScene(QPointF(control->width() * 0.75, control->height() * 0.5));
    const auto scale = double(image.width()) / window->width();
    const auto background = image.pixelColor(image.width() / 2, image.height() - 3);
    const auto selector =
        image.pixelColor(static_cast<int>(point.x() * scale), static_cast<int>(point.y() * scale));
    qInfo() << "Rendered colors" << background << selector << "dark" << dark;
    return (background.lightness() < 128) == dark && (selector.lightness() < 128) == dark;
}

void finish_english(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                    const QString &path = {}) {
    engine.rootObjects().first()->setProperty("page", 4);
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *scroll = find_item(window->contentItem(), QStringLiteral("settingsScroll"));
    if (auto *content = scroll->property("contentItem").value<QObject *>()) {
        content->setProperty("contentY", 0);
    }
    model.setLanguage(1);
    model.setTheme(1);
    QTimer::singleShot(250, &engine, [&engine, &model, path] {
        const bool valid =
            check_language(engine, QStringLiteral("Settings")) && model.languageIndex() == 1 &&
            scene_colors(engine, false) &&
            save_screenshot(engine, path.isEmpty() ? QString{} : path + QStringLiteral(".light.png"));
        if (!valid) {
            QCoreApplication::exit(1);
            return;
        }
        auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        verify_language_popup(*find_item(window->contentItem(), QStringLiteral("languageSelector")), path);
    });
}

bool battery_lease_lifecycle(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                             const std::vector<int> &requests) {
    if (requests.empty() || requests.back() != 1000)
        return false;
    model.setBatteryIntervalMs(100);
    if (requests.back() != 100)
        return false;
    engine.rootObjects().first()->setProperty("page", 4);
    const bool released = requests.back() == 0;
    model.setBatteryIntervalMs(1000);
    return released;
}
void capture_icon_choices(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                          const QString &path, bool captureOnly, QObject *editor) {
    auto *picker = engine.rootObjects().first()->findChild<QObject *>(QStringLiteral("presetIconPicker"));
    if (!picker || !QMetaObject::invokeMethod(picker, "open")) {
        QCoreApplication::exit(1);
        return;
    }
    QTimer::singleShot(150, &engine, [&engine, &model, path, captureOnly, editor, picker] {
        const bool captured = picker->property("visible").toBool() &&
                              save_screenshot(engine, path + QStringLiteral(".preset-icons.png"));
        QMetaObject::invokeMethod(picker, "close");
        QMetaObject::invokeMethod(editor, "close");
        if (!captured || captureOnly)
            QCoreApplication::exit(captured ? 0 : 1);
        else
            finish_english(engine, model, path);
    });
}

bool populate_preview_buttons(presentation::PresetsModel &presets, const QString &id,
                              const QVariantList &buttons) {
    const auto demo = preview::demo_presets().front();
    presets.renamePreset(id, QString::fromStdString(demo.title));
    for (qsizetype index = 0; index < buttons.size(); ++index) {
        const auto &button = demo.buttons[static_cast<std::size_t>(index)];
        QVariantList actions;
        for (const auto &action : button.actions)
            actions.append(QVariantMap{{"kind", static_cast<int>(action.kind)},
                                       {"value", QString::fromStdString(action.value)}});
        if (!presets.saveButton(id, {{"id", buttons[index].toMap().value("id")},
                                     {"title", QString::fromStdString(button.title)},
                                     {"icon", QString::fromStdString(button.icon)},
                                     {"actions", actions}}))
            return false;
    }
    return true;
}
void capture_preview_editor(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                            const QString &path, bool captureOnly) {
    auto *editor = engine.rootObjects().first()->findChild<QObject *>(QStringLiteral("presetButtonEditor"));
    const auto *presets =
        engine.rootObjects().first()->property("presets").value<presentation::PresetsModel *>();
    const auto preset = presets->items().first().toMap();
    const auto button = preset.value("buttons").toList().first();
    if (!editor || !QMetaObject::invokeMethod(editor, "edit", Q_ARG(QVariant, QVariant(preset)),
                                              Q_ARG(QVariant, button))) {
        QCoreApplication::exit(1);
        return;
    }
    QTimer::singleShot(300, &engine, [&engine, &model, editor, path, captureOnly] {
        if (!editor->property("visible").toBool() ||
            !save_screenshot(engine, path + QStringLiteral(".preset-editor.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        capture_icon_choices(engine, model, path, captureOnly, editor);
    });
}
bool ensure_preview_presets(presentation::PresetsModel &presets) {
    if (!presets.items().empty())
        return true;
    presets.addPreset();
    const auto preset = presets.items().first().toMap();
    return populate_preview_buttons(presets, preset.value("id").toString(), preset.value("buttons").toList());
}
void preview_presets(QQmlApplicationEngine &engine, presentation::ManagerModel &model, const QString &path,
                     bool captureOnly = false) {
    auto *root = engine.rootObjects().first();
    auto *presets = root->property("presets").value<presentation::PresetsModel *>();
    if (!presets || !ensure_preview_presets(*presets)) {
        QCoreApplication::exit(1);
        return;
    }
    root->setProperty("page", 6);
    QTimer::singleShot(150, &engine, [&engine, &model, path, captureOnly] {
        if (!save_screenshot(engine, path + QStringLiteral(".tray-settings.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        capture_preview_editor(engine, model, path, captureOnly);
    });
}
void preview_compact_pages(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                           const QString &path, int step = 0) {
    if (step == 4) {
        preview_presets(engine, model, path, true);
        return;
    }
    auto *root = engine.rootObjects().first();
    const std::array pages{0, 4, 2, 5};
    root->setProperty("page", pages[static_cast<std::size_t>(step)]);
    root->setProperty("height", step == 1 ? 1800 : 1280);
    QTimer::singleShot(150, &engine, [&engine, &model, path, step] {
        const std::array suffixes{".overview.png", ".settings.png", ".hotkeys.png", ".about.png"};
        if (!save_screenshot(engine, path + QLatin1String(suffixes[static_cast<std::size_t>(step)]))) {
            QCoreApplication::exit(1);
            return;
        }
        preview_compact_pages(engine, model, path, step + 1);
    });
}

void preview_device_controls(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                             const QString &path, bool captureOnly) {
    auto *root = engine.rootObjects().first();
    root->setProperty("page", 3);
    if (captureOnly && QGuiApplication::platformName() == QStringLiteral("offscreen"))
        root->setProperty("height", 1280);
    QTimer::singleShot(150, &engine, [&engine, &model, path, captureOnly] {
        if (!save_screenshot(engine, path + QStringLiteral(".device-controls.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        if (captureOnly)
            preview_compact_pages(engine, model, path);
        else
            preview_presets(engine, model, path, false);
    });
}

application::overview::DeviceState battery_fixture() {
    application::overview::DeviceState fixture;
    fixture.vendor_input = application::shortcuts::VendorInputState::Ready;
    fixture.microphone = {application::microphone::Status::Ready, false, "preview"};
    fixture.displays = {application::display::Status::Ready,
                        {{"internal", "Built-in display", 2560, 1600, 120, {60, 120, 165}, true}},
                        "preview"};
    fixture.battery = {
        application::battery::Status::Available, application::battery::ChargeLimit::Protection80, {}};
    fixture.battery_capability = {
        application::battery::Status::Available,
        {application::battery::ChargeLimit::Protection80, application::battery::ChargeLimit::Full},
        {}};
    fixture.battery_telemetry = {application::battery::TelemetryStatus::Available,
                                 true,
                                 true,
                                 false,
                                 79,
                                 65.0,
                                 83.0,
                                 99.0,
                                 16.5,
                                 20.0};
    return fixture;
}
std::shared_ptr<std::vector<int>> observe_battery_requests(presentation::DeviceControlsModel &controls,
                                                           QQmlApplicationEngine &engine) {
    const auto requests = std::make_shared<std::vector<int>>();
    QObject::connect(&controls, &presentation::DeviceControlsModel::batteryWatchRequested, &engine,
                     [requests](int interval) { requests->push_back(interval); });
    return requests;
}
void preview_battery(QQmlApplicationEngine &engine, presentation::ManagerModel &model, const QString &path,
                     bool captureOnly = false) {
    const auto fixture = battery_fixture();
    auto *root = engine.rootObjects().first();
    auto *controls = root->property("controls").value<presentation::DeviceControlsModel *>();
    if (!controls) {
        QCoreApplication::exit(1);
        return;
    }
    controls->acceptState(fixture);
    const auto requests = observe_battery_requests(*controls, engine);
    if (auto *window = qobject_cast<QQuickWindow *>(root);
        window && QGuiApplication::platformName() == QStringLiteral("offscreen"))
        window->requestActivate();
    root->setProperty("page", 3);
    QTimer::singleShot(150, &engine, [&engine, &model, path, requests, captureOnly] {
        if (!save_screenshot(engine, path + QStringLiteral(".battery.png")) ||
            !battery_lease_lifecycle(engine, model, *requests)) {
            QCoreApplication::exit(1);
            return;
        }
        preview_device_controls(engine, model, path, captureOnly);
    });
}
void preview_license(QQmlApplicationEngine &engine, presentation::ManagerModel &model, const QString &path) {
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *button = find_item(window->contentItem(), QStringLiteral("licensesButton"));
    if (button == nullptr || !QMetaObject::invokeMethod(button, "clicked")) {
        QCoreApplication::exit(1);
        return;
    }
    QTimer::singleShot(250, &engine, [&engine, &model, path] {
        auto *dialog = engine.rootObjects().first()->findChild<QObject *>(QStringLiteral("licenseDialog"));
        if (dialog == nullptr || !dialog->property("visible").toBool() ||
            !save_screenshot(engine, path + QStringLiteral(".license.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        QMetaObject::invokeMethod(dialog, "close");
        preview_battery(engine, model, path);
    });
}

void preview_about(QQmlApplicationEngine &engine, presentation::ManagerModel &model, const QString &path) {
    engine.rootObjects().first()->setProperty("page", 5);
    QTimer::singleShot(150, &engine, [&engine, &model, path] {
        if (!save_screenshot(engine, path + QStringLiteral(".about.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        preview_license(engine, model, path);
    });
}
bool enter_port(QQuickItem &field, int port) {
    field.forceActiveFocus();
    if (!QMetaObject::invokeMethod(&field, "selectAll"))
        return false;
    QKeyEvent input(QEvent::KeyPress, Qt::Key_unknown, Qt::NoModifier, QString::number(port));
    QCoreApplication::sendEvent(field.window(), &input);
    return field.property("text").toString() == QString::number(port);
}
bool apply_remote_port(QQuickItem &page, const presentation::ManagerModel &model, int next, bool mcp) {
    const auto prefix = mcp ? QStringLiteral("mcp") : QStringLiteral("homeAssistant");
    auto *port = find_item(&page, prefix + QStringLiteral("Port"));
    auto *apply = find_item(&page, prefix + QStringLiteral("Apply"));
    const auto saved = [&model, mcp] {
        return (mcp ? model.mcp() : model.homeAssistant()).value("port").toInt();
    };
    const int original = saved();
    return port && apply && port->isVisible() && !apply->isVisible() &&
           port->property("text").toInt() == original && enter_port(*port, next) && saved() == original &&
           apply->isVisible() && apply->isEnabled() && QMetaObject::invokeMethod(apply, "click") &&
           saved() == next && !apply->isVisible();
}
bool select_integration(QQuickItem &window, const QString &navigationName) {
    auto *link = find_item(&window, navigationName);
    return link && link->isVisible() && QMetaObject::invokeMethod(link, "click") &&
           link->property("highlighted").toBool();
}
bool check_integration_navigation(QQuickItem &window) {
    const auto *hotkeys = find_item(&window, QStringLiteral("navigation2"));
    const auto *mcp = find_item(&window, QStringLiteral("navigation7"));
    const auto *home = find_item(&window, QStringLiteral("navigation8"));
    const auto *settings = find_item(&window, QStringLiteral("navigation4"));
    return hotkeys && mcp && home && settings && hotkeys->y() < mcp->y() && mcp->y() < home->y() &&
           home->y() < settings->y() && !find_item(&window, QStringLiteral("mcpEnabled")) &&
           !find_item(&window, QStringLiteral("homeAssistantEnabled"));
}
bool check_mcp_port_controls(QQuickItem &page, const presentation::ManagerModel &model) {
    auto *toggle = find_item(&page, QStringLiteral("mcpEnabled"));
    auto *port = find_item(&page, QStringLiteral("mcpPort"));
    if (!toggle || !port || port->isVisible() || !QMetaObject::invokeMethod(toggle, "click"))
        return false;
    const int original = model.mcp().value("port").toInt();
    const int updated = original == 65535 ? original - 1 : original + 1;
    if (!apply_remote_port(page, model, updated, true))
        return false;
    return enter_port(*port, original) && QMetaObject::invokeMethod(toggle, "click") && !port->isVisible() &&
           model.mcp().value("port").toInt() == updated && QMetaObject::invokeMethod(toggle, "click") &&
           apply_remote_port(page, model, original, true);
}
bool check_mcp_options_order(QQuickItem &page) {
    const auto *port = find_item(&page, QStringLiteral("mcpPort"));
    const auto *apply = find_item(&page, QStringLiteral("mcpApply"));
    const auto *lan = find_item(&page, QStringLiteral("mcpLanAccess"));
    const auto *mode = find_item(&page, QStringLiteral("mcpAuthentication"));
    const auto *clients = find_item(&page, QStringLiteral("mcpTokenSettings"));
    const auto top = [&page](const QQuickItem *item) { return item->mapToItem(&page, QPointF{}).y(); };
    return port && apply && port->parentItem() == apply->parentItem() && lan && mode && clients &&
           top(port) < top(lan) && top(lan) < top(mode) && top(mode) < top(clients);
}
bool check_mcp_port_draft(QQuickItem &window, const presentation::ManagerModel &model) {
    if (!select_integration(window, QStringLiteral("navigation7")))
        return false;
    auto *details = find_item(&window, QStringLiteral("mcpConfiguration"));
    return details && details->isVisible() && check_mcp_port_controls(*details, model);
}

void remove_popup_animation(QObject *popup) {
    if (!popup)
        return;
    for (const auto *name : {"enter", "exit"}) {
        const auto *meta = popup->metaObject();
        const auto property = meta->property(meta->indexOfProperty(name));
        if (property.isValid())
            property.write(popup, QVariant(property.metaType()));
    }
}
bool check_mcp_token_editor(QQuickWindow &window, const presentation::ManagerModel &model) {
    auto *tokens = find_item(window.contentItem(), QStringLiteral("mcpTokenSettings"));
    if (!tokens)
        return false;
    auto *add = find_item(window.contentItem(), QStringLiteral("addMcpToken"));
    auto *dialog = tokens->findChild<QObject *>(QStringLiteral("mcpTokenDialog"));
    remove_popup_animation(dialog);
    if (!add || !dialog || !QMetaObject::invokeMethod(add, "click") ||
        !dialog->property("visible").toBool()) {
        qWarning() << "MCP add dialog did not open" << add << dialog;
        return false;
    }
    auto *name = dialog->findChild<QObject *>(QStringLiteral("mcpTokenName"));
    auto *save = dialog->findChild<QObject *>(QStringLiteral("mcpTokenSave"));
    if (!name || !save || !name->setProperty("text", QStringLiteral("Test client")) ||
        !QMetaObject::invokeMethod(save, "click")) {
        qWarning() << "MCP add dialog could not submit its name" << name << save;
        return false;
    }
    const auto clients = model.mcp().value("tokens").toList();
    const auto client = clients.value(0).toMap();
    return clients.size() == 1 && client.value("name") == QStringLiteral("Test client") &&
           client.value("read").toBool() && client.value("allow_lock").toBool() &&
           !client.value("allow_shutdown").toBool() && !client.contains("digest") &&
           client.value("device_permissions").toInt() ==
               application::remote_control::default_mcp_token_access().effective_device_permissions() &&
           !dialog->property("opened").toBool();
}

bool check_mcp_permissions_dialog(QQuickWindow &window, const presentation::ManagerModel &model,
                                  const QString &path) {
    using application::remote_control::device_permission;
    using application::remote_control::Grant;
    auto *tokens = find_item(window.contentItem(), QStringLiteral("mcpTokenSettings"));
    auto *trigger = tokens ? find_item(tokens, QStringLiteral("mcpTokenManage")) : nullptr;
    auto *dialog = tokens ? tokens->findChild<QObject *>(QStringLiteral("mcpManagementDialog")) : nullptr;
    remove_popup_animation(dialog);
    if (!trigger || !dialog || dialog->property("visible").toBool() ||
        !QMetaObject::invokeMethod(trigger, "click") || !dialog->property("visible").toBool())
        return false;
    auto *body = dialog->property("contentItem").value<QQuickItem *>();
    auto *volume = body ? find_item(body, QStringLiteral("remoteAllowVolume")) : nullptr;
    auto *name = body ? find_item(body, QStringLiteral("remoteConnectionName")) : nullptr;
    auto *save = dialog->findChild<QObject *>(QStringLiteral("remotePermissionsSave"));
    if (!volume || !volume->isVisible() || !save || !name || !name->isVisible() ||
        !volume->property("checked").toBool())
        return false;
    const auto client = [&model] { return model.mcp().value("tokens").toList().value(0).toMap(); };
    const auto original = client().value("device_permissions").toInt();
    return QMetaObject::invokeMethod(volume, "click") &&
           client().value("device_permissions").toInt() == original &&
           QMetaObject::invokeMethod(dialog, "reject") && QMetaObject::invokeMethod(trigger, "click") &&
           volume->property("checked").toBool() && QMetaObject::invokeMethod(volume, "click") &&
           window.grabWindow().save(path + QStringLiteral(".mcp-permissions.png")) &&
           QMetaObject::invokeMethod(save, "click") && !dialog->property("opened").toBool() &&
           client().value("device_permissions").toInt() == (original & ~device_permission(Grant::Volume)) &&
           client().value("name").toString() == QStringLiteral("Test client") &&
           client().value("read").toBool();
}
bool stage_port_and_enable_lan(QQuickItem &page, const presentation::ManagerModel &model) {
    auto *port = find_item(&page, QStringLiteral("mcpPort"));
    auto *lan = find_item(&page, QStringLiteral("mcpLanAccess"));
    auto *apply = find_item(&page, QStringLiteral("mcpApply"));
    const auto original = model.mcp().value("port").toInt();
    const auto updated = original == 65535 ? original - 1 : original + 1;
    return port && lan && apply && enter_port(*port, updated) && apply->isEnabled() &&
           QMetaObject::invokeMethod(lan, "click") && model.mcp().value("lan").toBool() &&
           QMetaObject::invokeMethod(lan, "click") && !model.mcp().value("lan").toBool() &&
           QMetaObject::invokeMethod(lan, "click") && model.mcp().value("lan").toBool() &&
           model.mcp().value("port").toInt() == original && port->property("text").toInt() == updated &&
           apply->isEnabled();
}
bool choose_mcp_authentication(QQuickItem &mode, QObject &dialog, int index) {
    const auto active_index = mode.property("currentIndex").toInt();
    return mode.setProperty("currentIndex", index) &&
           QMetaObject::invokeMethod(&mode, "activated", Q_ARG(int, index)) &&
           dialog.property("visible").toBool() && mode.property("currentIndex").toInt() == active_index;
}
bool check_mcp_authentication_confirmation(QQuickItem &page, const presentation::ManagerModel &model) {
    auto *mode = find_item(&page, QStringLiteral("mcpAuthentication"));
    auto *dialog = page.findChild<QObject *>(QStringLiteral("mcpAuthenticationConfirmation"));
    remove_popup_animation(dialog);
    const auto *add = find_item(&page, QStringLiteral("addMcpToken"));
    if (!mode || !dialog || !choose_mcp_authentication(*mode, *dialog, 1) ||
        !QMetaObject::invokeMethod(dialog, "reject") || model.mcp().value("anonymous").toBool())
        return false;
    if (!choose_mcp_authentication(*mode, *dialog, 1) || !QMetaObject::invokeMethod(dialog, "accept") ||
        !model.mcp().value("anonymous").toBool() || model.mcp().value("lan").toBool() ||
        (add && add->isVisible()))
        return false;
    return choose_mcp_authentication(*mode, *dialog, 0) && QMetaObject::invokeMethod(dialog, "accept") &&
           !model.mcp().value("anonymous").toBool() && model.mcp().value("tokens").toList().size() == 1;
}
bool check_mcp_independent_changes(QQuickItem &window, const presentation::ManagerModel &model) {
    auto *page = find_item(&window, QStringLiteral("mcpConfiguration"));
    const auto original = model.mcp().value("port").toInt();
    if (!page || !stage_port_and_enable_lan(*page, model) ||
        !check_mcp_authentication_confirmation(*page, model))
        return false;
    auto *port = find_item(page, QStringLiteral("mcpPort"));
    auto *apply = find_item(page, QStringLiteral("mcpApply"));
    return port && apply && apply->isEnabled() && model.mcp().value("port").toInt() == original &&
           enter_port(*port, original) && !apply->isVisible();
}
bool check_addresses_dialog(QQuickWindow &window) {
    auto *page = find_item(window.contentItem(), QStringLiteral("mcpConfiguration"));
    if (!page)
        return false;
    auto *trigger = find_item(page, QStringLiteral("mcpAddresses"));
    auto *dialog = page->findChild<QObject *>(QStringLiteral("mcpAddressDialog"));
    remove_popup_animation(dialog);
    if (!trigger || !dialog || !trigger->isVisible() || !QMetaObject::invokeMethod(trigger, "click"))
        return false;
    return dialog->property("visible").toBool() && QMetaObject::invokeMethod(dialog, "close");
}

bool check_mcp_connection_dialogs(QQuickWindow &window, const presentation::ManagerModel &model) {
    if (!check_addresses_dialog(window)) {
        qWarning("MCP address dialog failed.");
        return false;
    }
    if (!check_mcp_token_editor(window, model)) {
        qWarning("MCP connection dialog failed.");
        return false;
    }
    return true;
}
bool check_home_assistant_pairing(QQuickItem &page) {
    auto *trigger = find_item(&page, QStringLiteral("homeAssistantPairing"));
    auto *dialog = page.findChild<QObject *>(QStringLiteral("homeAssistantPairingDialog"));
    remove_popup_animation(dialog);
    if (!trigger || !dialog || dialog->property("visible").toBool() ||
        !QMetaObject::invokeMethod(trigger, "click") || !dialog->property("visible").toBool())
        return false;
    const auto *generate = dialog->findChild<QObject *>(QStringLiteral("homeAssistantGenerateCode"));
    const auto *copy = dialog->findChild<QObject *>(QStringLiteral("homeAssistantCopyCode"));
    return generate && copy && generate->property("visible").toBool() &&
           !copy->property("visible").toBool() && QMetaObject::invokeMethod(dialog, "close");
}
bool check_shutdown_confirmation(QQuickItem &body, QObject &dialog) {
    auto *shutdown = find_item(&body, QStringLiteral("remoteAllowShutdown"));
    auto *confirm = dialog.findChild<QObject *>(QStringLiteral("remotePermissionsSave"));
    auto *back = dialog.findChild<QObject *>(QStringLiteral("remotePermissionsCancel"));
    const auto confirming = [&dialog] { return dialog.property("confirmingShutdown").toBool(); };
    return shutdown && confirm && back && QMetaObject::invokeMethod(shutdown, "click") && confirming() &&
           !shutdown->property("checked").toBool() && QMetaObject::invokeMethod(back, "click") &&
           !confirming() && !shutdown->property("checked").toBool() &&
           QMetaObject::invokeMethod(shutdown, "click") && QMetaObject::invokeMethod(confirm, "click") &&
           shutdown->property("checked").toBool() && QMetaObject::invokeMethod(shutdown, "click") &&
           !shutdown->property("checked").toBool();
}
bool check_home_assistant_permissions(QQuickItem &page, const presentation::ManagerModel &model,
                                      const QString &path) {
    using application::remote_control::device_permission;
    using application::remote_control::Grant;
    auto *trigger = find_item(&page, QStringLiteral("homeAssistantManage"));
    auto *dialog = page.findChild<QObject *>(QStringLiteral("homeAssistantPermissionsDialog"));
    remove_popup_animation(dialog);
    auto *port = find_item(&page, QStringLiteral("homeAssistantPort"));
    auto *apply = find_item(&page, QStringLiteral("homeAssistantApply"));
    const auto saved_port = model.homeAssistant().value("port").toInt();
    const auto draft_port = saved_port > 65533 ? saved_port - 2 : saved_port + 2;
    if (!trigger || !dialog || !port || !apply || !enter_port(*port, draft_port) || !apply->isVisible() ||
        !QMetaObject::invokeMethod(trigger, "click") || !dialog->property("visible").toBool())
        return false;
    auto *body = dialog->property("contentItem").value<QQuickItem *>();
    auto *volume = body ? find_item(body, QStringLiteral("remoteAllowVolume")) : nullptr;
    auto *media = body ? find_item(body, QStringLiteral("remoteAllowMedia")) : nullptr;
    auto *save = dialog->findChild<QObject *>(QStringLiteral("remotePermissionsSave"));
    const auto permissions = [&model] { return model.homeAssistant().value("device_permissions").toInt(); };
    const int original = permissions();
    return volume && media && save && check_shutdown_confirmation(*body, *dialog) &&
           volume->property("checked").toBool() && media->property("checked").toBool() &&
           page.window()->grabWindow().save(path + QStringLiteral(".home-assistant-permissions.png")) &&
           QMetaObject::invokeMethod(volume, "click") && permissions() == original &&
           QMetaObject::invokeMethod(save, "click") && !dialog->property("opened").toBool() &&
           permissions() == (original & ~device_permission(Grant::Volume)) &&
           model.homeAssistant().value("port").toInt() == saved_port &&
           port->property("text").toInt() == draft_port && apply->isVisible() &&
           QMetaObject::invokeMethod(trigger, "click") && media->property("checked").toBool() &&
           QMetaObject::invokeMethod(volume, "click") && QMetaObject::invokeMethod(save, "click") &&
           permissions() == original && enter_port(*port, saved_port) && !apply->isVisible();
}
bool check_home_assistant_page(QQuickItem &window, presentation::ManagerModel &model, const QString &path) {
    if (!select_integration(window, QStringLiteral("navigation8")))
        return false;
    auto *page = find_item(&window, QStringLiteral("homeAssistantConfiguration"));
    if (!page || !page->isVisible())
        return false;
    auto *toggle = find_item(page, QStringLiteral("homeAssistantEnabled"));
    auto *port = find_item(page, QStringLiteral("homeAssistantPort"));
    auto *hint = find_item(page, QStringLiteral("homeAssistantDiscoveryHint"));
    const auto original = model.homeAssistant().value("port").toInt();
    const int updated = original > 65533 ? original - 2 : original + 2;
    return toggle && port && hint && !port->isVisible() && !hint->isVisible() &&
           QMetaObject::invokeMethod(toggle, "click") && port->isVisible() && hint->isVisible() &&
           window.window()->grabWindow().save(path + QStringLiteral(".home-assistant.png")) &&
           model.mcp().value("enabled").toBool() && model.homeAssistant().value("allow_lock").toBool() &&
           !model.homeAssistant().value("allow_shutdown").toBool() &&
           apply_remote_port(*page, model, updated, false) &&
           apply_remote_port(*page, model, original, false) &&
           check_home_assistant_permissions(*page, model, path) && page->property("pairingActive").toBool() &&
           check_home_assistant_pairing(*page) && QMetaObject::invokeMethod(toggle, "click") &&
           !page->property("pairingActive").toBool() && !port->isVisible() && !hint->isVisible() &&
           select_integration(window, QStringLiteral("navigation7"));
}
bool set_up_local_mcp_preview(QQuickWindow &window, presentation::ManagerModel &model, const QString &path) {
    if (!check_integration_navigation(*window.contentItem()) ||
        !check_mcp_port_draft(*window.contentItem(), model)) {
        qWarning("Integration navigation or MCP port draft failed.");
        return false;
    }
    if (!check_mcp_connection_dialogs(window, model))
        return false;
    if (!check_mcp_permissions_dialog(window, model, path)) {
        qWarning("MCP permissions dialog failed.");
        return false;
    }
    if (!check_mcp_independent_changes(*window.contentItem(), model)) {
        qWarning("Independent MCP port, network and authentication changes failed.");
        return false;
    }
    return check_home_assistant_page(*window.contentItem(), model, path);
}
bool save_mcp_settings_preview(QQmlApplicationEngine &engine, const QString &path) {
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *mcp = window ? find_item(window->contentItem(), QStringLiteral("mcpConfiguration")) : nullptr;
    return mcp && check_mcp_options_order(*mcp) && save_screenshot(engine, path);
}
void preview_indicators(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                        const QString &path) {
    if (path.isEmpty()) {
        finish_english(engine, model);
        return;
    }
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    if (!window || !set_up_local_mcp_preview(*window, model, path)) {
        qWarning("MCP settings workflow failed in the isolated preference fixture.");
        QCoreApplication::exit(1);
        return;
    }
    QTimer::singleShot(150, &engine, [&engine, &model, path] {
        if (!save_mcp_settings_preview(engine, path + QStringLiteral(".indicator.png"))) {
            qWarning("Could not verify the MCP settings layout.");
            QCoreApplication::exit(1);
            return;
        }
        qInfo("MCP and Home Assistant settings workflow passed.");
        preview_about(engine, model, path);
    });
}
void end_tooltip_preview(QQuickWindow &window) {
    const QPointF corner{};
    QMouseEvent move(QEvent::MouseMove, corner, window.mapToGlobal(corner.toPoint()), Qt::NoButton,
                     Qt::NoButton, Qt::NoModifier);
    QCoreApplication::sendEvent(&window, &move);
}
void preview_fixed_shortcut(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                            const QString &path) {
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *binding = find_item(window->contentItem(), QStringLiteral("fnKFixedBinding"));
    if (binding == nullptr) {
        QCoreApplication::exit(1);
        return;
    }
    const auto position = binding->mapToScene(QPointF(binding->width() / 2, binding->height() / 2));
    QMouseEvent hover(QEvent::MouseMove, position, window->mapToGlobal(position.toPoint()), Qt::NoButton,
                      Qt::NoButton, Qt::NoModifier);
    // Synthetic event stays inside this isolated QQuickWindow; never move the desktop pointer.
    QCoreApplication::sendEvent(window, &hover);
    QTimer::singleShot(250, &engine, [&engine, &model, path, window] {
        save_screenshot(engine, path.isEmpty() ? QString{} : path + QStringLiteral(".hotkeys-tooltip.png"));
        end_tooltip_preview(*window);
        engine.rootObjects().first()->setProperty("page", 4);
        QTimer::singleShot(150, &engine,
                           [&engine, &model, path] { preview_indicators(engine, model, path); });
    });
}

QQuickItem *enable_vendor_hotkeys_fixture(QQuickWindow &window) {
    auto *button = find_item(window.contentItem(), QStringLiteral("navigation2"));
    auto *controls = window.property("controls").value<presentation::DeviceControlsModel *>();
    if (button == nullptr || controls == nullptr || button->isVisible())
        return nullptr;
    controls->acceptState(battery_fixture());
    return button->isVisible() ? button : nullptr;
}

void preview_hotkeys(QQmlApplicationEngine &engine, presentation::ManagerModel &model, const QString &path) {
    auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
    auto *button = enable_vendor_hotkeys_fixture(*window);
    if (button == nullptr || !QMetaObject::invokeMethod(button, "clicked") ||
        engine.rootObjects().first()->property("page").toInt() != 2) {
        QCoreApplication::exit(1);
        return;
    }
    QTimer::singleShot(150, &engine, [&engine, &model, path] {
        auto *window = qobject_cast<QQuickWindow *>(engine.rootObjects().first());
        auto *selector = find_item(window->contentItem(), QStringLiteral("vendorKeyActionSelector"));
        if (selector == nullptr || !QMetaObject::invokeMethod(selector, "activated", Q_ARG(int, 2)) ||
            model.vendorKeyAction() != 2 ||
            !QMetaObject::invokeMethod(selector, "activated", Q_ARG(int, 1)) ||
            model.vendorKeyAction() != 3) {
            QCoreApplication::exit(1);
            return;
        }
        model.setVendorKeyAction(1);
        if (!save_screenshot(engine, path + QStringLiteral(".hotkeys.png"))) {
            QCoreApplication::exit(1);
            return;
        }
        preview_fixed_shortcut(engine, model, path);
    });
}

} // namespace

void schedule_ui_contract(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                          const QString &screenshot) {
    QTimer::singleShot(400, &engine, [&engine, &model, screenshot] {
        // Visit About explicitly: pages are created on demand and retained.
        engine.rootObjects().first()->setProperty("page", 5);
        engine.rootObjects().first()->setProperty("page", 4);
        model.setLanguage(2);
        model.setTheme(2);
        QTimer::singleShot(150, &engine, [&engine, &model, screenshot] {
            const bool valid = check_language(engine, QStringLiteral("Настройки")) &&
                               model.themeIndex() == 2 && scene_colors(engine, true) &&
                               QApplication::palette().color(QPalette::Window).lightness() < 128 &&
                               save_screenshot(engine, screenshot);
            if (!valid) {
                QCoreApplication::exit(1);
                return;
            }
            preview_hotkeys(engine, model, screenshot);
        });
    });
}
void schedule_preset_preview(QQmlApplicationEngine &engine, presentation::ManagerModel &model,
                             const QString &screenshot) {
    model.setLanguage(2);
    model.setTheme(qEnvironmentVariable("MANAGER_PREVIEW_THEME") == QStringLiteral("light") ? 1 : 2);
    QTimer::singleShot(150, &engine,
                       [&engine, &model, screenshot] { preview_battery(engine, model, screenshot, true); });
}
} // namespace manager::desktop
