pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Redmibook.Manager
import ".."

Surface {
    id: root
    required property ManagerModel manager
    property bool forMcp: false
    readonly property var configuration: forMcp ? manager.mcp : manager.homeAssistant
    property var draft: ({})
    property bool applying: false
    readonly property bool hasDraft: Object.keys(draft).length > 0
    cornerRadius: manager.cornerRadius

    function draftValue(key: string): var {
        return key in draft ? draft[key] : configuration[key]
    }

    function matchesSaved(key: string, value: var): bool {
        return configuration[key] === (key === "port" ? Number(value) : value)
    }

    function stage(key: string, value: var): void {
        const next = Object.assign({}, draft)
        if (matchesSaved(key, value))
            delete next[key]
        else
            next[key] = value
        draft = next
    }

    function setIntegrationEnabled(enabled: bool): void {
        const settings = Object.assign({}, configuration, { enabled: enabled })
        manager.saveRemoteConnection(forMcp, settings, false, configuration.revision)
    }

    function applyDraft(): void {
        const settings = Object.assign({}, configuration, draft)
        settings.port = Number(settings.port)
        applying = true
        if (!manager.saveRemoteConnection(forMcp, settings, false, configuration.revision))
            applying = false
    }

    onConfigurationChanged: {
        if (!configuration.enabled) {
            draft = ({})
            applying = false
            if (addresses && addresses.opened)
                addresses.close()
            return
        }
        const remaining = Object.assign({}, draft)
        for (const key of Object.keys(draft)) {
            if (matchesSaved(key, draft[key]))
                delete remaining[key]
        }
        if (Object.keys(remaining).length !== Object.keys(draft).length)
            draft = remaining
        if (!hasDraft)
            applying = false
    }

    Connections {
        target: root.manager
        function onErrorOccurred() { root.applying = false }
    }

    ColumnLayout {
        width: parent.width
        spacing: 10

        RowLayout {
            Layout.fillWidth: true
            Label {
                text: root.forMcp ? qsTr("MCP") : qsTr("Home Assistant")
                font.pixelSize: 18
                font.bold: true
                Layout.fillWidth: true
            }
            Button {
                objectName: root.forMcp ? "mcpAddresses" : "homeAssistantAddresses"
                visible: root.configuration.enabled
                text: qsTr("Connection addresses")
                onClicked: addresses.open()
            }
        }
        CheckBox {
            objectName: root.forMcp ? "mcpEnabled" : "homeAssistantEnabled"
            text: root.forMcp
                ? (root.configuration.lan ? qsTr("Enable MCP on the local network") : qsTr("Enable MCP on this laptop"))
                : qsTr("Enable Home Assistant")
            enabled: !root.applying
            checked: root.configuration.enabled
            onClicked: {
                root.setIntegrationEnabled(checked)
                checked = Qt.binding(() => root.configuration.enabled)
            }
        }

        ColumnLayout {
            Layout.fillWidth: true
            visible: root.configuration.enabled
            spacing: 8
            enabled: !root.applying

            CheckBox {
                visible: root.forMcp
                text: qsTr("Allow reading laptop state")
                checked: root.draftValue("read")
                onClicked: root.stage("read", checked)
            }
            CheckBox {
                visible: root.forMcp
                text: qsTr("Allow device controls")
                checked: root.draftValue("control")
                onClicked: root.stage("control", checked)
            }
            CheckBox {
                visible: !root.forMcp || root.draftValue("control")
                text: qsTr("Allow locking the laptop")
                checked: root.draftValue("allow_lock")
                onClicked: root.stage("allow_lock", checked)
            }
            CheckBox {
                visible: !root.forMcp || root.draftValue("control")
                text: qsTr("Allow shutting down the laptop")
                checked: root.draftValue("allow_shutdown")
                onClicked: root.stage("allow_shutdown", checked)
            }

            RowLayout {
                Layout.fillWidth: true
                Label { text: qsTr("Port") }
                TextField {
                    id: port
                    objectName: root.forMcp ? "mcpPort" : "homeAssistantPort"
                    Layout.preferredWidth: 88
                    text: String(root.draftValue("port"))
                    maximumLength: 5
                    inputMethodHints: Qt.ImhDigitsOnly
                    Accessible.name: qsTr("Port")
                    validator: IntValidator { bottom: 1024; top: 65535; locale: "C" }
                    onTextEdited: root.stage("port", text)
                }
                Item { Layout.fillWidth: true }
                Button {
                    objectName: root.forMcp ? "mcpApply" : "homeAssistantApply"
                    enabled: root.hasDraft && port.acceptableInput
                    text: qsTr("Apply")
                    onClicked: root.applyDraft()
                }
            }

            ColumnLayout {
                visible: !root.forMcp
                Layout.fillWidth: true
                spacing: 6
                Label { text: qsTr("Pairing code") }
                Button {
                    text: root.configuration.pairing_code ? qsTr("Replace pairing code") : qsTr("Generate pairing code")
                    enabled: root.configuration.ready
                    onClicked: root.manager.saveRemoteConnection(false, root.configuration, true,
                                                                   root.configuration.revision)
                }
                RowLayout {
                    Layout.fillWidth: true
                    visible: !!root.configuration.pairing_code
                    TextArea {
                        Layout.fillWidth: true
                        Accessible.name: qsTr("Pairing code")
                        readOnly: true
                        selectByMouse: true
                        wrapMode: TextEdit.WrapAnywhere
                        text: root.configuration.pairing_code || ""
                    }
                    Button {
                        text: qsTr("Copy pairing code")
                        display: AbstractButton.IconOnly
                        icon.source: "qrc:/icons/copy.svg"
                        Accessible.name: text
                        ToolTip.visible: hovered || activeFocus
                        ToolTip.text: text
                        onClicked: root.manager.copyRemoteConnection(false, 0)
                    }
                }

                Label { text: qsTr("Home Assistant server") }
                RowLayout {
                    Layout.fillWidth: true
                    TextField {
                        id: server
                        Layout.fillWidth: true
                        Accessible.name: qsTr("Home Assistant server")
                        placeholderText: "http://homeassistant.local:8123"
                        text: root.configuration.server || ""
                        maximumLength: 2048
                        inputMethodHints: Qt.ImhUrlCharactersOnly
                        onAccepted: if (text.trim().length > 0) root.manager.openHomeAssistant(text)
                    }
                    Button {
                        text: qsTr("Open in Home Assistant")
                        enabled: server.text.trim().length > 0
                        onClicked: root.manager.openHomeAssistant(server.text)
                    }
                }
            }
        }
    }

    ModalDialog {
        id: addresses
        objectName: root.forMcp ? "mcpAddressDialog" : "homeAssistantAddressDialog"
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(620, parent.width - 40)
        modal: true
        cornerRadius: root.cornerRadius
        title: qsTr("Connection addresses")
        closePolicy: Popup.CloseOnEscape

        contentItem: ScrollView {
            id: addressScroll
            clip: true
            contentWidth: availableWidth
            implicitHeight: Math.min(350, addressContent.implicitHeight)

            ColumnLayout {
                id: addressContent
                width: addressScroll.availableWidth
                spacing: 12

                Label {
                    visible: root.forMcp
                    text: root.configuration.lan ? qsTr("Local network access") : qsTr("Access from this laptop only")
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                }
                Button {
                    visible: root.forMcp
                    text: root.configuration.lan ? qsTr("Restrict to this laptop") : qsTr("Allow access from the local network")
                    onClicked: {
                        const settings = Object.assign({}, root.configuration, { lan: !root.configuration.lan })
                        root.manager.saveRemoteConnection(true, settings, false, root.configuration.revision)
                    }
                }
                Label {
                    text: root.configuration.ready ? qsTr("No active IPv4 addresses") : qsTr("The listener is not ready")
                    visible: root.configuration.addresses.length === 0
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                }
                Label {
                    visible: !root.forMcp && root.configuration.addresses.length > 0
                    text: qsTr("Port %1").arg(root.configuration.port)
                    Layout.fillWidth: true
                }
                Repeater {
                    model: root.configuration.addresses
                    delegate: RowLayout {
                        id: addressRow
                        required property var modelData
                        required property int index
                        Layout.fillWidth: true
                        spacing: 12
                        ColumnLayout {
                            Layout.fillWidth: true
                            spacing: 2
                            Label {
                                text: addressRow.modelData.name || qsTr("This laptop")
                                font.bold: true
                                Layout.fillWidth: true
                                elide: Text.ElideRight
                            }
                            Label {
                                text: addressRow.modelData.address
                                Layout.fillWidth: true
                                wrapMode: Text.WrapAnywhere
                            }
                        }
                        Button {
                            text: qsTr("Copy address")
                            onClicked: root.manager.copyRemoteAddress(root.forMcp, addressRow.index)
                        }
                        Button {
                            visible: root.forMcp && root.configuration.can_copy
                            text: qsTr("Copy MCP setup")
                            onClicked: root.manager.copyRemoteConnection(true, addressRow.index)
                        }
                    }
                }
                Button {
                    visible: root.forMcp && !root.configuration.can_copy
                    enabled: root.configuration.ready
                    text: qsTr("Generate MCP setup")
                    onClicked: root.manager.saveRemoteConnection(true, root.configuration, true,
                                                                   root.configuration.revision)
                }
                Button {
                    visible: root.configuration.has_certificate
                    text: qsTr("Copy MCP trust certificate")
                    onClicked: root.manager.copyMcpCertificate()
                }
            }
        }

        footer: DialogButtonBox {
            Button {
                text: qsTr("Close")
                DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
            }
            onRejected: addresses.close()
        }
    }
}
