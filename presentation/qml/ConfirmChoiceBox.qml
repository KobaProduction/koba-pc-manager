pragma ComponentBehavior: Bound
import QtQuick

ChoiceBox {
    id: root
    required property int selectedIndex
    required property string confirmationTitle
    required property var confirmationMessages
    property string confirmationObjectName: "choiceConfirmation"
    property real cornerRadius: 8
    signal confirmed(int index)

    currentIndex: selectedIndex
    onActivated: index => {
        currentIndex = Qt.binding(() => root.selectedIndex)
        if (index >= 0 && index !== selectedIndex) {
            confirmation.targetIndex = index
            confirmation.open()
        }
    }
    onSelectedIndexChanged: if (confirmation) confirmation.close()
    onEnabledChanged: if (!enabled && confirmation) confirmation.close()
    onVisibleChanged: if (!visible && confirmation) confirmation.close()

    ChangeDialog {
        id: confirmation
        objectName: root.confirmationObjectName
        property int targetIndex: -1
        cornerRadius: root.cornerRadius
        title: root.confirmationTitle
        message: root.confirmationMessages[targetIndex] || ""
        onAccepted: if (root.enabled && root.visible && targetIndex !== root.selectedIndex)
                        root.confirmed(targetIndex)
    }
}
