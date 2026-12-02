pragma ComponentBehavior: Bound
import QtQuick
import QtQuick.Controls

ModalDialog {
    id: root
    required property string message
    parent: Overlay.overlay
    anchors.centerIn: parent
    width: Math.min(460, parent.width - 40)
    modal: true
    closePolicy: Popup.CloseOnEscape

    contentItem: Item {
        implicitHeight: copy.implicitHeight
        Label {
            id: copy
            width: Math.max(0, root.width - root.leftPadding - root.rightPadding)
            wrapMode: Text.WordWrap
            text: root.message
        }
    }
    footer: DialogButtonBox {
        Button {
            text: qsTr("Cancel")
            DialogButtonBox.buttonRole: DialogButtonBox.RejectRole
        }
        Button {
            text: qsTr("Change")
            DialogButtonBox.buttonRole: DialogButtonBox.AcceptRole
        }
    }
}
