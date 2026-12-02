pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts
import Redmibook.Manager
import ".."

Item {
    id: root
    objectName: "mcpTokenSettings"
    required property ManagerModel manager
    required property var configuration
    signal copyRequested(string tokenId)
    implicitHeight: body.implicitHeight

    function create(): void {
        editor.revision = configuration.revision
        nameField.text = ""
        editor.open()
    }

    function manage(token: var): void {
        management.clientId = token.id
        management.edit(token.name, token, configuration.revision)
    }

    function confirmTokenChange(revoke: bool): void {
        confirmation.revoke = revoke
        confirmation.open()
    }

    ColumnLayout {
        id: body
        width: parent.width
        spacing: 8

        Label {
            visible: root.configuration.tokens.length === 0
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
            opacity: 0.8
            text: qsTr("Add a connection to set its permissions.")
        }
        Repeater {
            model: root.configuration.tokens
            delegate: RemoteConnectionRow {
                id: row
                required property var modelData
                Layout.fillWidth: true
                access: modelData
                managementButtonName: "mcpTokenManage"
                canCopy: !!modelData.can_copy
                ready: root.configuration.ready
                onCopyRequested: root.copyRequested(modelData.id)
                onManageRequested: root.manage(modelData)
            }
        }
    }

    ModalDialog {
        id: editor
        objectName: "mcpTokenDialog"
        property string revision: ""
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(540, parent.width - 40)
        modal: true
        cornerRadius: root.manager.cornerRadius
        title: qsTr("Add connection")
        closePolicy: Popup.CloseOnEscape

        contentItem: ColumnLayout {
            spacing: 6
            Label { text: qsTr("Connection name") }
            TextField {
                id: nameField
                objectName: "mcpTokenName"
                Layout.fillWidth: true
                Accessible.name: qsTr("Connection name")
                maximumLength: 64
                onAccepted: if (saveConnection.enabled) saveConnection.click()
            }
        }

        footer: DialogButtonBox {
            Button {
                id: saveConnection
                objectName: "mcpTokenSave"
                text: qsTr("Save")
                enabled: nameField.text.trim().length > 0
                DialogButtonBox.buttonRole: DialogButtonBox.ActionRole
                onClicked: {
                    if (root.manager.saveMcpToken("", { name: nameField.text }, false, editor.revision))
                        editor.close()
                }
            }
            Button {
                text: qsTr("Cancel")
                DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
            }
            onRejected: editor.close()
        }
    }

    RemotePermissionDialog {
        id: management
        objectName: "mcpManagementDialog"
        property string clientId: ""
        canManageToken: true
        cornerRadius: root.manager.cornerRadius
        onReplaceTokenRequested: root.confirmTokenChange(false)
        onRevokeTokenRequested: root.confirmTokenChange(true)
        onSaveRequested: (values, revision) => {
            if (root.manager.saveMcpToken(management.clientId, values, false, revision))
                management.close()
        }
    }

    ModalDialog {
        id: confirmation
        property bool revoke: false
        parent: Overlay.overlay
        anchors.centerIn: parent
        width: Math.min(450, parent.width - 40)
        modal: true
        cornerRadius: root.manager.cornerRadius
        title: revoke ? qsTr("Revoke this connection?") : qsTr("Replace the token?")
        contentItem: Label {
            wrapMode: Text.WordWrap
            text: qsTr("The current token will stop working.")
        }
        footer: DialogButtonBox {
            Button {
                text: confirmation.revoke ? qsTr("Revoke") : qsTr("Replace token")
                DialogButtonBox.buttonRole: DialogButtonBox.ActionRole
                onClicked: {
                    const accepted = confirmation.revoke
                        ? root.manager.revokeMcpToken({id: management.clientId, revision: management.revision})
                        : root.manager.saveMcpToken(management.clientId, {}, true, management.revision)
                    if (accepted) {
                        confirmation.close()
                        management.close()
                    }
                }
            }
            Button {
                text: qsTr("Cancel")
                DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
            }
            onRejected: confirmation.close()
        }
    }
}
