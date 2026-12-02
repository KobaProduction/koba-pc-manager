pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

RowLayout {
    id: root
    required property var access
    required property string managementButtonName
    property bool canCopy: false
    property bool ready: false
    signal copyRequested
    signal manageRequested
    spacing: 8

    function summary(): string {
        const grants = []
        if (access.read)
            grants.push(qsTr("Read"))
        const deviceCount = [1, 2, 4, 8, 16].filter(bit => (access.device_permissions & bit) !== 0).length
        if (deviceCount > 0)
            grants.push(qsTr("%n device permission(s)", "", deviceCount))
        if (access.allow_lock)
            grants.push(qsTr("Lock"))
        if (access.allow_shutdown)
            grants.push(qsTr("Shut down"))
        return grants.length > 0 ? grants.join(" · ") : qsTr("No permissions")
    }

    ColumnLayout {
        spacing: 2
        Layout.fillWidth: true
        Layout.minimumWidth: 0
        Label {
            text: root.access.name
            textFormat: Text.PlainText
            Layout.fillWidth: true
            elide: Text.ElideRight
        }
        Label {
            text: root.summary()
            opacity: 0.8
            Layout.fillWidth: true
            wrapMode: Text.WordWrap
        }
    }
    ToolButton {
        visible: root.canCopy
        enabled: root.ready
        text: qsTr("Copy connection setup")
        display: AbstractButton.IconOnly
        icon.source: "qrc:/icons/copy.svg"
        icon.color: palette.buttonText
        Accessible.name: text
        ToolTip.visible: hovered || activeFocus
        ToolTip.text: text
        onClicked: root.copyRequested()
    }
    Button {
        objectName: root.managementButtonName
        text: qsTr("Manage")
        onClicked: root.manageRequested()
    }
}
