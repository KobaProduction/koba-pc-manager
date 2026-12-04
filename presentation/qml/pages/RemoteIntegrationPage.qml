pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import QtQuick.Window
import Redmibook.Manager
import ".."

ScrollView {
    id: root
    objectName: forMcp ? "mcpConfiguration" : "homeAssistantConfiguration"
    required property ManagerModel manager
    required property bool forMcp
    readonly property string integrationName: forMcp ? qsTr("MCP") : qsTr("Home Assistant")
    readonly property var configuration: forMcp ? manager.mcp : manager.homeAssistant
    property var draftPort: undefined
    property var pendingChanges: ({})
    property string addressTokenId: ""
    readonly property bool hasPortDraft: draftPort !== undefined
    readonly property bool applying: Object.keys(pendingChanges).length > 0
    readonly property bool pairingActive: !forMcp && configuration.enabled && visible && enabled
                                         && Window.window !== null && Window.window.visible
                                         && Window.window.visibility !== Window.Minimized
    onPairingActiveChanged: if (!forMcp && manager) manager.setHomeAssistantPairingOpen(pairingActive)
    Component.onDestruction: if (!forMcp && manager) manager.setHomeAssistantPairingOpen(false)
    rightPadding: 20
    clip: true
    contentWidth: availableWidth
    ScrollBar.vertical: ScrollBar {
        parent: root
        x: root.width - width
        height: root.height
        policy: ScrollBar.AsNeeded
    }

    function saveChanges(changes: var): void {
        saveAtRevision(changes, configuration.revision)
    }

    function saveAtRevision(changes: var, revision: string): bool {
        if (applying)
            return false
        pendingChanges = changes
        const settings = Object.assign({}, configuration, changes)
        if (manager.saveRemoteConnection(forMcp, settings, revision))
            return true
        pendingChanges = ({})
        return false
    }

    function openAddresses(tokenId: string): void {
        addressTokenId = tokenId
        addresses.open()
    }

    onConfigurationChanged: {
        if (!configuration.enabled) {
            draftPort = undefined
            if (pendingChanges.enabled !== true)
                pendingChanges = ({})
            if (addresses)
                addresses.close()
            if (pairing)
                pairing.close()
            if (permissions)
                permissions.close()
            return
        }
        if (hasPortDraft && Number(draftPort) === configuration.port)
            draftPort = undefined
        if (applying && Object.keys(pendingChanges).every(key => configuration[key] === pendingChanges[key]))
            pendingChanges = ({})
    }

    onEnabledChanged: if (!enabled)
        pendingChanges = ({})
    Connections {
        target: root.manager
        function onErrorOccurred() { root.pendingChanges = ({}) }
    }

    ColumnLayout {
        width: root.availableWidth
        spacing: 12

        Surface {
            Layout.fillWidth: true
            cornerRadius: root.manager.cornerRadius
            contentItem: ColumnLayout {
                spacing: 10

                RowLayout {
                    Layout.fillWidth: true
                    Label {
                        text: root.integrationName
                        font.pixelSize: 18
                        font.bold: true
                        Layout.fillWidth: true
                    }
                    Button {
                        objectName: root.forMcp ? "mcpAddresses" : "homeAssistantAddresses"
                        visible: root.configuration.enabled
                        text: qsTr("Connection addresses")
                        onClicked: root.openAddresses("")
                    }
                }

                Switch {
                    objectName: root.forMcp ? "mcpEnabled" : "homeAssistantEnabled"
                    text: qsTr("Enable integration")
                    enabled: !root.applying
                    checked: root.configuration.enabled
                    onClicked: {
                        root.saveChanges({ enabled: checked })
                        checked = Qt.binding(() => root.configuration.enabled)
                    }
                }

                Label {
                    objectName: "homeAssistantDiscoveryHint"
                    visible: root.configuration.enabled && (!root.forMcp || root.configuration.anonymous)
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    opacity: 0.8
                    text: root.forMcp
                          ? qsTr("Any app on this computer can read its state. Device controls require a token.")
                          : qsTr("Keep this page open while Home Assistant discovers the computer.")
                }

                ColumnLayout {
                    Layout.fillWidth: true
                    visible: root.configuration.enabled
                    spacing: 8
                    enabled: !root.applying

                    RowLayout {
                        Layout.fillWidth: true
                        Label { text: qsTr("Port") }
                        TextField {
                            id: port
                            objectName: root.forMcp ? "mcpPort" : "homeAssistantPort"
                            Layout.preferredWidth: 88
                            text: root.hasPortDraft ? root.draftPort : String(root.configuration.port)
                            maximumLength: 5
                            inputMethodHints: Qt.ImhDigitsOnly
                            Accessible.name: qsTr("Port")
                            validator: IntValidator { bottom: 1024; top: 65535; locale: "C" }
                            onTextEdited: root.draftPort = Number(text) === root.configuration.port ? undefined : text
                            onAccepted: if (portApply.visible && portApply.enabled)
                                            root.saveChanges({ port: Number(text) })
                        }
                        Button {
                            id: portApply
                            objectName: root.forMcp ? "mcpApply" : "homeAssistantApply"
                            visible: root.hasPortDraft
                            enabled: port.acceptableInput
                            text: qsTr("Apply")
                            Accessible.name: qsTr("Apply port")
                            onClicked: root.saveChanges({ port: Number(port.text) })
                        }
                        Item { Layout.fillWidth: true }
                    }
                    CheckBox {
                        objectName: "mcpLanAccess"
                        visible: root.forMcp && !root.configuration.anonymous
                        text: qsTr("Allow access from the local network")
                        checked: root.configuration.lan
                        onClicked: {
                            root.saveChanges({ lan: checked })
                            checked = Qt.binding(() => root.configuration.lan)
                        }
                    }
                    RowLayout {
                        visible: root.forMcp
                        Layout.fillWidth: true
                        Label { text: qsTr("Authentication") }
                        ConfirmChoiceBox {
                            objectName: "mcpAuthentication"
                            Accessible.name: qsTr("Authentication")
                            Layout.fillWidth: true
                            model: [qsTr("Bearer token"), qsTr("No token (local read-only)")]
                            selectedIndex: root.configuration.anonymous ? 1 : 0
                            cornerRadius: root.manager.cornerRadius
                            confirmationObjectName: "mcpAuthenticationConfirmation"
                            confirmationTitle: qsTr("Change MCP authentication?")
                            confirmationMessages: [
                                qsTr("MCP clients will need a Bearer token. Existing connections without a token will close."),
                                qsTr("MCP will be available only on this computer. Local apps will be able to read its state without a token. Device control and network access will be disabled.")
                            ]
                            onConfirmed: index => root.saveChanges(index === 1
                                ? { anonymous: true, lan: false } : { anonymous: false })
                        }
                    }
                }
            }
        }

        Surface {
            visible: root.configuration.enabled && (!root.forMcp || !root.configuration.anonymous)
            enabled: !root.applying
            Layout.fillWidth: true
            cornerRadius: root.manager.cornerRadius
            contentItem: ColumnLayout {
                spacing: 10
                RowLayout {
                    Layout.fillWidth: true
                    Label {
                        text: qsTr("Connections")
                        font.pixelSize: 18
                        font.bold: true
                        Layout.fillWidth: true
                    }
                    Button {
                        objectName: root.forMcp ? "addMcpToken" : "homeAssistantPairing"
                        text: root.forMcp ? qsTr("Add connection") : qsTr("Pairing code")
                        enabled: !root.forMcp || (mcpClients.editor !== null && root.configuration.can_add_token)
                        onClicked: {
                            if (root.forMcp)
                                mcpClients.editor.create()
                            else
                                pairing.open()
                        }
                    }
                }
                Loader {
                    id: mcpClients
                    readonly property McpTokenSettings editor: item as McpTokenSettings
                    active: root.forMcp && root.configuration.enabled && !root.configuration.anonymous
                    visible: active
                    Layout.fillWidth: true
                    sourceComponent: McpTokenSettings {
                        manager: root.manager
                        configuration: root.configuration
                        onCopyRequested: tokenId => root.openAddresses(tokenId)
                    }
                }
                RemoteConnectionRow {
                    visible: !root.forMcp
                    Layout.fillWidth: true
                    access: Object.assign({}, root.configuration, { name: root.integrationName })
                    managementButtonName: "homeAssistantManage"
                    onManageRequested: permissions.edit(root.integrationName, root.configuration,
                                                             root.configuration.revision)
                }
            }
        }
    }

    RemotePermissionDialog {
        id: permissions
        objectName: "homeAssistantPermissionsDialog"
        cornerRadius: root.manager.cornerRadius
        onSaveRequested: (values, revision) => {
            if (root.saveAtRevision(values, revision))
                permissions.close()
        }
    }

    ModalDialog {
        id: pairing
        objectName: "homeAssistantPairingDialog"
        readonly property string code: root.configuration.pairing_code || ""
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(540, parent.width - 40)
        modal: true
        cornerRadius: root.manager.cornerRadius
        title: qsTr("Pairing code")
        closePolicy: Popup.CloseOnEscape

        contentItem: ColumnLayout {
            spacing: 10
            Label {
                Layout.fillWidth: true
                wrapMode: Text.WordWrap
                text: !root.configuration.ready ? qsTr("The listener is not ready")
                    : pairing.code ? qsTr("Paste the code in Home Assistant within five minutes. Keep this page open.")
                                   : qsTr("Create a one-time code to pair with Home Assistant.")
            }
            TextArea {
                objectName: "homeAssistantPairingCode"
                visible: pairing.code.length > 0
                Layout.fillWidth: true
                Accessible.name: qsTr("Pairing code")
                readOnly: true
                selectByMouse: true
                wrapMode: TextEdit.WrapAnywhere
                text: pairing.code
            }
            RowLayout {
                Layout.fillWidth: true
                Button {
                    objectName: "homeAssistantGenerateCode"
                    text: pairing.code ? qsTr("Replace pairing code") : qsTr("Generate pairing code")
                    enabled: root.configuration.ready && root.pairingActive
                    onClicked: root.manager.generateHomeAssistantPairingCode()
                }
                Button {
                    objectName: "homeAssistantCopyCode"
                    visible: pairing.code.length > 0
                    text: qsTr("Copy pairing code")
                    onClicked: root.manager.copyRemoteConnection(false, 0)
                }
            }
        }

        footer: DialogButtonBox {
            Button {
                text: qsTr("Close")
                DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
            }
            onRejected: pairing.close()
        }
    }

    ModalDialog {
        id: addresses
        objectName: root.forMcp ? "mcpAddressDialog" : "homeAssistantAddressDialog"
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(620, parent.width - 40)
        modal: true
        cornerRadius: root.manager.cornerRadius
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
                    text: root.configuration.lan ? qsTr("Local network access") : qsTr("Access from this computer only")
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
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
                                text: addressRow.modelData.name || qsTr("This computer")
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
                            visible: root.forMcp && (root.configuration.anonymous || root.addressTokenId !== "")
                            text: qsTr("Copy MCP setup")
                            onClicked: {
                                if (root.manager.copyMcpSetup(root.addressTokenId, addressRow.index))
                                    addresses.close()
                            }
                        }
                    }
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
