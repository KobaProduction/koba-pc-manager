pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ModalDialog {
    id: root
    property bool canManageToken: false
    property string connectionName: ""
    property string revision: ""
    property var initial: ({})
    property var edits: ({})
    property bool confirmingShutdown: false
    signal saveRequested(var values, string revision)
    signal replaceTokenRequested
    signal revokeTokenRequested

    function edit(name: string, values: var, settingsRevision: string): void {
        connectionName = name
        revision = settingsRevision
        initial = {
            read: values.read, device_permissions: values.device_permissions,
            allow_lock: values.allow_lock, allow_shutdown: values.allow_shutdown
        }
        nameField.text = name
        edits = ({})
        confirmingShutdown = false
        open()
    }

    function update(changes: var): void {
        const next = Object.assign({}, edits)
        for (const key of Object.keys(changes)) {
            if (changes[key] === initial[key])
                delete next[key]
            else
                next[key] = changes[key]
        }
        edits = next
    }

    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.min(440, parent.width - 40)
    padding: 18
    title: confirmingShutdown ? qsTr("Allow remote shutdown?") : qsTr("Manage connection")
    modal: true
    closePolicy: Popup.CloseOnEscape

    contentItem: StackLayout {
        currentIndex: root.confirmingShutdown ? 1 : 0
        implicitHeight: currentIndex === 0 ? scroller.implicitHeight : warning.implicitHeight
        ScrollView {
            id: scroller
            clip: true
            contentWidth: availableWidth
            implicitHeight: body.implicitHeight

            ColumnLayout {
                id: body
                width: scroller.availableWidth
                spacing: 8
                Label {
                    Layout.fillWidth: true
                    text: root.canManageToken ? qsTr("Connection name") : root.connectionName
                    textFormat: Text.PlainText
                    elide: Text.ElideRight
                }
                TextField {
                    id: nameField
                    objectName: "remoteConnectionName"
                    visible: root.canManageToken
                    Layout.fillWidth: true
                    Accessible.name: qsTr("Connection name")
                    maximumLength: 64
                    onTextEdited: root.update({ name: text.trim() === root.connectionName ? undefined : text.trim() })
                }
                Label {
                    text: qsTr("Permissions")
                    font.bold: true
                }
                RemotePermissions {
                    Layout.fillWidth: true
                    values: Object.assign({}, root.initial, root.edits)
                    canChangeReadPermission: root.canManageToken
                    onChanged: changes => root.update(changes)
                    onShutdownRequested: root.confirmingShutdown = true
                }
                RowLayout {
                    visible: root.canManageToken
                    Layout.fillWidth: true
                    Button {
                        text: qsTr("Replace token")
                        onClicked: root.replaceTokenRequested()
                    }
                    Button {
                        text: qsTr("Revoke")
                        onClicked: root.revokeTokenRequested()
                    }
                }
            }
        }
        Label {
            id: warning
            text: qsTr("This connection will be able to shut down the computer remotely.")
            wrapMode: Text.WordWrap
            Layout.fillWidth: true
        }
    }
    footer: ColumnLayout {
        spacing: 0
        ToolSeparator {
            orientation: Qt.Horizontal
            Layout.fillWidth: true
        }
        RowLayout {
            Layout.fillWidth: true
            Layout.leftMargin: root.padding
            Layout.rightMargin: root.padding
            Layout.topMargin: 8
            Layout.bottomMargin: root.padding
            spacing: 8
            Button {
                objectName: "remotePermissionsSave"
                Layout.fillWidth: true
                Layout.preferredWidth: 0
                text: root.confirmingShutdown ? qsTr("Allow") : qsTr("Save")
                enabled: root.confirmingShutdown || (Object.keys(root.edits).length > 0
                    && (!root.canManageToken || nameField.text.trim().length > 0))
                onClicked: {
                    if (root.confirmingShutdown) {
                        root.update({ allow_shutdown: true })
                        root.confirmingShutdown = false
                    } else {
                        root.saveRequested(Object.assign({}, root.initial, root.edits), root.revision)
                    }
                }
            }
            Button {
                objectName: "remotePermissionsCancel"
                Layout.fillWidth: true
                Layout.preferredWidth: 0
                text: root.confirmingShutdown ? qsTr("Back") : qsTr("Cancel")
                onClicked: {
                    if (root.confirmingShutdown)
                        root.confirmingShutdown = false
                    else
                        root.reject()
                }
            }
        }
    }
}
