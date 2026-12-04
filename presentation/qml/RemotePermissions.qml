pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls
import QtQuick.Layouts

ColumnLayout {
    id: root
    required property var values
    property bool canChangeReadPermission: false
    signal changed(var update)
    signal shutdownRequested
    spacing: 0

    CheckBox {
        Layout.fillWidth: true
        enabled: root.canChangeReadPermission
        text: qsTr("Read device state")
        checked: !!root.values.read
        onClicked: {
            root.changed({ read: checked })
            checked = Qt.binding(() => !!root.values.read)
        }
    }
    Repeater {
        model: [
            { bit: 1, name: "Brightness", label: qsTr("Change brightness") },
            { bit: 2, name: "Volume", label: qsTr("Change volume and mute") },
            { bit: 4, name: "Media", label: qsTr("Control media playback") },
            { bit: 8, name: "FirmwareProfile", label: qsTr("Change performance profile") },
            { bit: 16, name: "PowerScheme", label: qsTr("Change power scheme") }
        ]
        delegate: CheckBox {
            required property var modelData
            Layout.fillWidth: true
            objectName: "remoteAllow" + modelData.name
            text: modelData.label
            checked: (root.values.device_permissions & modelData.bit) !== 0
            onClicked: {
                const active = root.values.device_permissions
                const bit = modelData.bit
                root.changed({ device_permissions: checked ? active | bit : active & ~bit })
                checked = Qt.binding(() => (root.values.device_permissions & modelData.bit) !== 0)
            }
        }
    }
    CheckBox {
        objectName: "remoteAllowLock"
        Layout.fillWidth: true
        text: qsTr("Lock the computer")
        checked: !!root.values.allow_lock
        onClicked: {
            root.changed({ allow_lock: checked })
            checked = Qt.binding(() => !!root.values.allow_lock)
        }
    }
    CheckBox {
        objectName: "remoteAllowShutdown"
        Layout.fillWidth: true
        text: qsTr("Shut down the computer")
        checked: !!root.values.allow_shutdown
        onClicked: {
            const requested = checked
            checked = Qt.binding(() => !!root.values.allow_shutdown)
            if (requested) {
                root.shutdownRequested()
            } else {
                root.changed({ allow_shutdown: false })
            }
        }
    }
}
