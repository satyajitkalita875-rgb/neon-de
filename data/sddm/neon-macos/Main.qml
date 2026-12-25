import QtQuick
import QtQuick.Effects

Rectangle {
    id: root
    width: 1920
    height: 1080
    color: "#0b0f19"

    // Proportional UI scale across 768p, 1080p, 1440p, and 4K displays
    readonly property real s: Math.max(0.76, Math.min(1.40, height / 1080.0))

    function cfgString(key, fallback) {
        if (typeof config === "undefined" || !config || config[key] === undefined || config[key] === null)
            return fallback
        var val = String(config[key]).trim()
        return val.length > 0 ? val : fallback
    }

    function cfgReal(key, fallback) {
        if (typeof config === "undefined" || !config || config[key] === undefined || config[key] === null)
            return fallback
        var num = Number(config[key])
        return isNaN(num) ? fallback : num
    }

    readonly property string displayFont: cfgString("fontFamily", "Inter Display")
    readonly property string bodyFont: cfgString("bodyFontFamily", "Inter")
    readonly property string clockFormat: cfgString("clockFormat", "h:mm")
    readonly property string dateFormat: cfgString("dateFormat", "dddd, MMMM d")
    readonly property string bgSource: cfgString("background", "background.jpg")
    readonly property real blurStrength: Math.max(0.0, Math.min(1.0, cfgReal("blurRadius", 0.90)))
    readonly property real topDimOpacity: Math.max(0.0, Math.min(0.65, cfgReal("topDimOpacity", 0.16)))
    readonly property real bottomDimOpacity: Math.max(0.0, Math.min(0.75, cfgReal("bottomDimOpacity", 0.30)))
    readonly property color accentColor: cfgString("accentColor", "#0A84FF")

    property int selectedUserIndex: (typeof userModel !== "undefined" && userModel && userModel.lastIndex >= 0) ? userModel.lastIndex : 0
    property int selectedSessionIndex: (typeof sessionModel !== "undefined" && sessionModel && sessionModel.lastIndex >= 0) ? sessionModel.lastIndex : 0
    property string currentUserName: (typeof userModel !== "undefined" && userModel && userModel.lastUser) ? userModel.lastUser : ""
    property string currentRealName: ""
    property string currentUserIcon: ""
    property string currentSessionName: "NEON DE"
    property bool loggingIn: false
    property bool loginFailed: false
    property string statusMessage: ""
    property bool sessionMenuOpen: false
    property bool entered: false
    property bool leaving: false
    property date currentTime: new Date()

    readonly property bool hasUsers: userHelperView.count > 0 || (typeof userModel !== "undefined" && userModel && userModel.count > 0)
    readonly property bool hasMultipleUsers: userHelperView.count > 1
    readonly property bool hasMultipleSessions: sessionHelperView.count > 1
    readonly property bool hasMultipleLayouts: typeof keyboard !== "undefined" && keyboard && keyboard.layouts && keyboard.layouts.length > 1
    readonly property bool capsLockOn: typeof keyboard !== "undefined" && keyboard && Boolean(keyboard.capsLock)
    readonly property string activeLayoutCode: {
        if (typeof keyboard === "undefined" || !keyboard || !keyboard.layouts || keyboard.layouts.length === 0)
            return ""
        var idx = keyboard.currentLayout >= 0 ? keyboard.currentLayout : 0
        if (idx >= keyboard.layouts.length) idx = 0
        var layout = keyboard.layouts[idx]
        var code = layout && layout.shortName ? String(layout.shortName).trim() : ""
        return code.length > 0 ? code.toUpperCase() : ""
    }
    readonly property string displayUserName: {
        var real = currentRealName.trim()
        if (real.length > 0) return real
        var name = currentUserName.trim()
        return name.length > 0 ? name : "User"
    }
    readonly property string userInitials: {
        var parts = displayUserName.trim().split(/\s+/)
        if (parts.length === 0 || parts[0].length === 0) return "U"
        if (parts.length === 1) return parts[0].charAt(0).toUpperCase()
        return (parts[0].charAt(0) + parts[parts.length - 1].charAt(0)).toUpperCase()
    }

    function formatClock(dt) {
        if (root.clockFormat === "h:mm") {
            var h = dt.getHours() % 12
            if (h === 0) h = 12
            var m = dt.getMinutes()
            return h + ":" + (m < 10 ? "0" + m : String(m))
        }
        return Qt.formatDateTime(dt, root.clockFormat)
    }

    function formatDate(dt) {
        return Qt.formatDateTime(dt, root.dateFormat)
    }

    function refreshUserMeta() {
        var item = userHelperView.currentItem
        if (item) {
            currentUserName = item.uName || ""
            currentRealName = item.uRealName || ""
            currentUserIcon = item.uIcon || ""
        }
    }

    function refreshSessionMeta() {
        var item = sessionHelperView.currentItem
        if (item && item.sName) {
            currentSessionName = item.sName
        }
    }

    function selectUser(delta) {
        if (!hasMultipleUsers) return
        selectedUserIndex = (selectedUserIndex + delta + userHelperView.count) % userHelperView.count
        userHelperView.currentIndex = selectedUserIndex
        refreshUserMeta()
        passwordInput.text = ""
        loginFailed = false
        statusMessage = ""
        passwordInput.forceActiveFocus()
    }

    function selectSession(idx) {
        if (typeof sessionModel === "undefined" || !sessionModel) return
        selectedSessionIndex = idx
        sessionHelperView.currentIndex = idx
        refreshSessionMeta()
        sessionMenuOpen = false
        passwordInput.forceActiveFocus()
    }

    function cycleKeyboardLayout() {
        if (!hasMultipleLayouts) return
        var next = (keyboard.currentLayout + 1) % keyboard.layouts.length
        keyboard.currentLayout = next
        passwordInput.forceActiveFocus()
    }

    function submitLogin() {
        if (loggingIn) return
        var user = currentUserName.trim()
        if (!hasUsers) user = manualUserInput.text.trim()
        if (user.length === 0) {
            loginFailed = true
            statusMessage = "Enter a username"
            manualUserInput.forceActiveFocus()
            shakeAnim.restart()
            return
        }
        loggingIn = true
        loginFailed = false
        statusMessage = "Signing in…"
        sddm.login(user, passwordInput.text, selectedSessionIndex)
    }

    // Reusable rounded frosted-glass layer sampling the single cached blurred wallpaper.
    component FrostedGlass: Item {
        id: glass
        property real radius: height / 2
        property real sourceX: 0
        property real sourceY: 0
        property color tint: Qt.rgba(1, 1, 1, 0.16)
        property color borderColor: Qt.rgba(1, 1, 1, 0.28)
        property real borderWidth: 1

        Item {
            id: glassMask
            anchors.fill: parent
            visible: false
            layer.enabled: true
            Rectangle {
                anchors.fill: parent
                radius: glass.radius
                color: "#FFFFFF"
            }
        }

        ShaderEffectSource {
            id: glassSample
            anchors.fill: parent
            sourceItem: blurredWallpaper
            sourceRect: Qt.rect(glass.sourceX, glass.sourceY, glass.width, glass.height)
            live: true
            visible: false
        }

        MultiEffect {
            anchors.fill: parent
            source: glassSample
            maskEnabled: true
            maskSource: glassMask
            autoPaddingEnabled: false
        }

        Rectangle {
            anchors.fill: parent
            radius: glass.radius
            color: glass.tint
            border.width: glass.borderWidth
            border.color: glass.borderColor
            Behavior on color { ColorAnimation { duration: 150; easing.type: Easing.OutCubic } }
            Behavior on border.color { ColorAnimation { duration: 150; easing.type: Easing.OutCubic } }
        }
    }

    // Hidden model helpers for clean reactive reads in Qt 6.
    ListView {
        id: userHelperView
        visible: false
        width: 1
        height: 1
        model: (typeof userModel !== "undefined") ? userModel : null
        currentIndex: root.selectedUserIndex
        delegate: Item {
            required property int index
            required property var model
            readonly property string uName: model.name ? String(model.name) : ""
            readonly property string uRealName: model.realName ? String(model.realName) : ""
            readonly property string uIcon: model.icon ? String(model.icon) : ""
        }
        onCurrentItemChanged: root.refreshUserMeta()
        onCountChanged: {
            if (root.selectedUserIndex >= count && count > 0)
                root.selectedUserIndex = 0
            currentIndex = root.selectedUserIndex
            root.refreshUserMeta()
        }
    }

    ListView {
        id: sessionHelperView
        visible: false
        width: 1
        height: 1
        model: (typeof sessionModel !== "undefined") ? sessionModel : null
        currentIndex: root.selectedSessionIndex
        delegate: Item {
            required property int index
            required property var model
            readonly property string sName: model.name ? String(model.name) : ""
        }
        onCurrentItemChanged: root.refreshSessionMeta()
        onCountChanged: {
            if (root.selectedSessionIndex >= count && count > 0)
                root.selectedSessionIndex = 0
            currentIndex = root.selectedSessionIndex
            root.refreshSessionMeta()
        }
    }

    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: root.currentTime = new Date()
    }

    Timer {
        id: errorClearTimer
        interval: 2800
        repeat: false
        onTriggered: {
            if (!root.loggingIn) {
                root.loginFailed = false
                root.statusMessage = ""
            }
        }
    }

    Connections {
        target: (typeof sddm !== "undefined") ? sddm : null
        function onLoginFailed() {
            root.loggingIn = false
            root.loginFailed = true
            root.statusMessage = "Incorrect password"
            passwordInput.text = ""
            passwordInput.forceActiveFocus()
            shakeAnim.restart()
            errorClearTimer.restart()
        }
        function onLoginSucceeded() {
            root.loggingIn = false
            root.loginFailed = false
            root.statusMessage = ""
            root.leaving = true
        }
    }

    Component.onCompleted: {
        refreshUserMeta()
        refreshSessionMeta()
        entered = true
        if (hasUsers) {
            passwordInput.forceActiveFocus()
        } else {
            manualUserInput.forceActiveFocus()
        }
    }

    // ─── Full-Bleed Wallpaper + Single Cached Blur Source ────────────────────
    Item {
        id: wallpaperLayer
        anchors.fill: parent

        Image {
            id: bgImage
            anchors.fill: parent
            source: root.bgSource
            fillMode: Image.PreserveAspectCrop
            asynchronous: false
            smooth: true
            mipmap: true
            cache: true
        }

        // Fallback dark atmospheric gradient if wallpaper file is missing
        Rectangle {
            anchors.fill: parent
            visible: bgImage.status !== Image.Ready
            gradient: Gradient {
                GradientStop { position: 0.0; color: "#111827" }
                GradientStop { position: 0.52; color: "#0b1120" }
                GradientStop { position: 1.0; color: "#05070d" }
            }
        }

        // Subtle top & bottom vignettes keep white typography crisp on bright or dark wallpapers
        Rectangle {
            anchors.fill: parent
            gradient: Gradient {
                GradientStop { position: 0.0; color: Qt.rgba(0.02, 0.03, 0.06, root.topDimOpacity) }
                GradientStop { position: 0.34; color: Qt.rgba(0.0, 0.0, 0.0, 0.02) }
                GradientStop { position: 0.68; color: Qt.rgba(0.0, 0.0, 0.0, 0.05) }
                GradientStop { position: 1.0; color: Qt.rgba(0.02, 0.03, 0.06, root.bottomDimOpacity) }
            }
        }
    }

    // Single full-screen blurred wallpaper surface sampled by all frosted glass widgets
    MultiEffect {
        id: blurredWallpaper
        anchors.fill: wallpaperLayer
        source: wallpaperLayer
        autoPaddingEnabled: false
        blurEnabled: true
        blur: root.blurStrength
        blurMax: 52
        saturation: 0.24
        brightness: 0.04
        visible: false
        layer.enabled: true
    }

    // Smooth fade-out on login + click-away handler for the session dropdown
    Item {
        id: uiRoot
        anchors.fill: parent
        opacity: root.leaving ? 0.0 : (root.entered ? 1.0 : 0.0)
        scale: root.entered ? 1.0 : 1.02
        Behavior on opacity { NumberAnimation { duration: root.leaving ? 220 : 320; easing.type: Easing.OutCubic } }
        Behavior on scale { NumberAnimation { duration: 360; easing.type: Easing.OutCubic } }

        MouseArea {
            anchors.fill: parent
            onClicked: {
                if (root.sessionMenuOpen) {
                    root.sessionMenuOpen = false
                }
                if (root.hasUsers) {
                    passwordInput.forceActiveFocus()
                } else {
                    manualUserInput.forceActiveFocus()
                }
            }
        }

        // ─── Top-Right Minimal Menu Bar Controls ─────────────────────────────
        Row {
            id: topRightControls
            anchors.top: parent.top
            anchors.right: parent.right
            anchors.topMargin: Math.round(14 * root.s)
            anchors.rightMargin: Math.round(20 * root.s)
            spacing: Math.round(8 * root.s)
            z: 20

            // Caps Lock badge (only visible while Caps Lock is active)
            Item {
                id: capsBadge
                visible: root.capsLockOn
                width: capsContent.implicitWidth + Math.round(14 * root.s)
                height: Math.round(26 * root.s)

                FrostedGlass {
                    anchors.fill: parent
                    radius: height / 2
                    sourceX: topRightControls.x + capsBadge.x
                    sourceY: topRightControls.y + capsBadge.y
                    tint: Qt.rgba(1, 1, 1, 0.20)
                    borderColor: Qt.rgba(1, 1, 1, 0.30)
                }

                Row {
                    id: capsContent
                    anchors.centerIn: parent
                    spacing: Math.round(4 * root.s)

                    Image {
                        width: Math.round(13 * root.s)
                        height: Math.round(13 * root.s)
                        source: "icons/capslock.svg"
                        sourceSize: Qt.size(Math.round(26 * root.s), Math.round(26 * root.s))
                        anchors.verticalCenter: parent.verticalCenter
                    }
                    Text {
                        text: "Caps"
                        font.family: root.bodyFont
                        font.pixelSize: Math.round(11 * root.s)
                        font.weight: Font.Medium
                        color: "#FFFFFF"
                        anchors.verticalCenter: parent.verticalCenter
                    }
                }
            }

            // Keyboard layout selector (bare macOS menu bar item; soft highlight on hover)
            Item {
                id: layoutButton
                visible: root.hasMultipleLayouts
                width: layoutContent.implicitWidth + Math.round(14 * root.s)
                height: Math.round(24 * root.s)

                Rectangle {
                    anchors.fill: parent
                    radius: Math.round(6 * root.s)
                    color: layoutArea.containsMouse ? Qt.rgba(1, 1, 1, 0.16) : "transparent"
                    Behavior on color { ColorAnimation { duration: 120; easing.type: Easing.OutCubic } }
                }

                Row {
                    id: layoutContent
                    anchors.centerIn: parent
                    spacing: Math.round(5 * root.s)
                    Image {
                        width: Math.round(13 * root.s)
                        height: Math.round(13 * root.s)
                        source: "icons/globe.svg"
                        sourceSize: Qt.size(Math.round(26 * root.s), Math.round(26 * root.s))
                        opacity: 0.90
                        anchors.verticalCenter: parent.verticalCenter
                    }
                    Text {
                        text: root.activeLayoutCode
                        font.family: root.bodyFont
                        font.pixelSize: Math.round(11.5 * root.s)
                        font.weight: Font.Medium
                        color: Qt.rgba(1, 1, 1, 0.92)
                        anchors.verticalCenter: parent.verticalCenter
                    }
                }

                MouseArea {
                    id: layoutArea
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: root.cycleKeyboardLayout()
                }
            }

            // Desktop session switcher (clean bare macOS menu bar label; soft highlight on hover/open)
            Item {
                id: sessionButton
                visible: sessionHelperView.count > 0
                width: sessionContent.implicitWidth + Math.round(14 * root.s)
                height: Math.round(24 * root.s)

                Rectangle {
                    anchors.fill: parent
                    radius: Math.round(6 * root.s)
                    color: (root.sessionMenuOpen || sessionArea.containsMouse)
                           ? Qt.rgba(1, 1, 1, 0.16)
                           : "transparent"
                    Behavior on color { ColorAnimation { duration: 120; easing.type: Easing.OutCubic } }
                }

                Row {
                    id: sessionContent
                    anchors.centerIn: parent
                    spacing: Math.round(4 * root.s)

                    Text {
                        text: root.currentSessionName
                        font.family: root.bodyFont
                        font.pixelSize: Math.round(12.5 * root.s)
                        font.weight: Font.Medium
                        color: Qt.rgba(1, 1, 1, 0.92)
                        anchors.verticalCenter: parent.verticalCenter
                    }

                    Image {
                        width: Math.round(11 * root.s)
                        height: Math.round(11 * root.s)
                        source: "icons/chevron-down.svg"
                        sourceSize: Qt.size(Math.round(22 * root.s), Math.round(22 * root.s))
                        opacity: 0.80
                        rotation: root.sessionMenuOpen ? 180 : 0
                        anchors.verticalCenter: parent.verticalCenter
                        Behavior on rotation { NumberAnimation { duration: 170; easing.type: Easing.OutCubic } }
                    }
                }

                MouseArea {
                    id: sessionArea
                    anchors.fill: parent
                    hoverEnabled: true
                    cursorShape: Qt.PointingHandCursor
                    onClicked: {
                        root.sessionMenuOpen = !root.sessionMenuOpen
                    }
                }
            }
        }

        // Compact native macOS-style frosted session menu
        Item {
            id: sessionMenu
            property real widestRow: Math.round(144 * root.s)
            visible: opacity > 0.01
            opacity: root.sessionMenuOpen ? 1.0 : 0.0
            scale: root.sessionMenuOpen ? 1.0 : 0.95
            transformOrigin: Item.TopRight
            width: Math.max(Math.round(156 * root.s), widestRow + Math.round(10 * root.s))
            height: sessionListCol.implicitHeight + Math.round(10 * root.s)
            anchors.top: topRightControls.bottom
            anchors.topMargin: Math.round(6 * root.s)
            anchors.right: topRightControls.right
            z: 30

            Behavior on opacity { NumberAnimation { duration: 150; easing.type: Easing.OutCubic } }
            Behavior on scale { NumberAnimation { duration: 165; easing.type: Easing.OutCubic } }

            // Tight edge keyline (subtle dark outer stroke like macOS NSMenu, no chunky blur slab)
            Rectangle {
                anchors.fill: parent
                anchors.margins: -1
                radius: Math.round(11 * root.s) + 1
                color: "transparent"
                border.width: 1
                border.color: Qt.rgba(0, 0, 0, 0.34)
            }

            FrostedGlass {
                anchors.fill: parent
                radius: Math.round(11 * root.s)
                sourceX: sessionMenu.x
                sourceY: sessionMenu.y
                tint: Qt.rgba(0.11, 0.11, 0.13, 0.72)
                borderColor: Qt.rgba(1, 1, 1, 0.18)
                borderWidth: 1
            }

            Column {
                id: sessionListCol
                anchors.fill: parent
                anchors.margins: Math.round(5 * root.s)
                spacing: Math.round(1 * root.s)

                Repeater {
                    model: (typeof sessionModel !== "undefined") ? sessionModel : null
                    delegate: Rectangle {
                        id: menuItem
                        required property int index
                        required property var model
                        readonly property bool isSelected: index === root.selectedSessionIndex
                        readonly property real desiredWidth: menuItemRow.implicitWidth + Math.round(22 * root.s)
                        width: sessionListCol.width
                        height: Math.round(26 * root.s)
                        radius: Math.round(6 * root.s)
                        // macOS menus show only a checkmark for active state; highlight only on hover
                        color: itemMouse.containsMouse ? Qt.rgba(1, 1, 1, 0.19) : "transparent"

                        onDesiredWidthChanged: {
                            if (desiredWidth > sessionMenu.widestRow)
                                sessionMenu.widestRow = desiredWidth
                        }
                        Component.onCompleted: {
                            if (desiredWidth > sessionMenu.widestRow)
                                sessionMenu.widestRow = desiredWidth
                        }

                        Row {
                            id: menuItemRow
                            anchors.verticalCenter: parent.verticalCenter
                            anchors.left: parent.left
                            anchors.leftMargin: Math.round(8 * root.s)
                            spacing: Math.round(6 * root.s)

                            Item {
                                width: Math.round(13 * root.s)
                                height: Math.round(13 * root.s)
                                anchors.verticalCenter: parent.verticalCenter
                                Image {
                                    anchors.fill: parent
                                    source: "icons/check.svg"
                                    sourceSize: Qt.size(Math.round(26 * root.s), Math.round(26 * root.s))
                                    opacity: 0.95
                                    visible: menuItem.isSelected
                                }
                            }

                            Text {
                                text: menuItem.model.name ? String(menuItem.model.name) : "Session"
                                font.family: root.bodyFont
                                font.pixelSize: Math.round(12.5 * root.s)
                                font.weight: menuItem.isSelected ? Font.Medium : Font.Normal
                                color: Qt.rgba(1, 1, 1, 0.94)
                                anchors.verticalCenter: parent.verticalCenter
                            }
                        }

                        MouseArea {
                            id: itemMouse
                            anchors.fill: parent
                            hoverEnabled: true
                            cursorShape: Qt.PointingHandCursor
                            onClicked: root.selectSession(menuItem.index)
                        }
                    }
                }
            }
        }

        // ─── Upper-Third macOS Sonoma / Sequoia Hero Clock ───────────────────
        Item {
            id: clockBlock
            anchors.top: parent.top
            anchors.topMargin: Math.round(root.height * 0.095)
            anchors.horizontalCenter: parent.horizontalCenter
            width: Math.max(dateText.implicitWidth, timeText.implicitWidth) + Math.round(48 * root.s)
            height: dateText.implicitHeight + timeText.implicitHeight + Math.round(16 * root.s)

            // Soft sibling shadow (never relies on layer.effect so software backends always draw text)
            Column {
                anchors.centerIn: parent
                anchors.verticalCenterOffset: Math.round(3 * root.s)
                spacing: Math.round(-10 * root.s)
                opacity: 0.26

                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: dateText.text
                    font: dateText.font
                    color: "#000000"
                }
                Text {
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: timeText.text
                    font: timeText.font
                    color: "#000000"
                }
            }

            Column {
                id: clockContent
                anchors.centerIn: parent
                spacing: Math.round(-10 * root.s)

                Text {
                    id: dateText
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: root.formatDate(root.currentTime)
                    font.family: root.displayFont
                    font.pixelSize: Math.round(25 * root.s)
                    font.weight: Font.DemiBold
                    font.letterSpacing: -0.2 * root.s
                    color: Qt.rgba(1, 1, 1, 0.90)
                }

                Text {
                    id: timeText
                    anchors.horizontalCenter: parent.horizontalCenter
                    text: root.formatClock(root.currentTime)
                    font.family: root.displayFont
                    font.pixelSize: Math.round(132 * root.s)
                    font.weight: Font.Bold
                    font.letterSpacing: -4.2 * root.s
                    color: Qt.rgba(1, 1, 1, 0.89)
                    renderType: Text.NativeRendering
                }
            }
        }

        // ─── Bottom-Center User Avatar, Name & Frosted Password Pill ─────────
        Column {
            id: authColumn
            anchors.bottom: powerRow.top
            anchors.bottomMargin: Math.round(30 * root.s)
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: Math.round(10 * root.s)

            // Avatar row (flanked by subtle switcher chevrons when multiple users exist)
            Item {
                id: avatarRow
                anchors.horizontalCenter: parent.horizontalCenter
                width: root.hasMultipleUsers ? Math.round(148 * root.s) : Math.round(64 * root.s)
                height: Math.round(64 * root.s)

                // Previous user button
                Item {
                    id: prevUserBtn
                    visible: root.hasMultipleUsers
                    width: Math.round(28 * root.s)
                    height: Math.round(28 * root.s)
                    anchors.left: parent.left
                    anchors.verticalCenter: parent.verticalCenter

                    FrostedGlass {
                        anchors.fill: parent
                        radius: height / 2
                        sourceX: authColumn.x + avatarRow.x + prevUserBtn.x
                        sourceY: authColumn.y + avatarRow.y + prevUserBtn.y
                        tint: prevUserArea.containsMouse ? Qt.rgba(1, 1, 1, 0.24) : Qt.rgba(1, 1, 1, 0.12)
                        borderColor: Qt.rgba(1, 1, 1, 0.26)
                    }
                    Image {
                        anchors.centerIn: parent
                        width: Math.round(14 * root.s)
                        height: Math.round(14 * root.s)
                        source: "icons/chevron-left.svg"
                        sourceSize: Qt.size(Math.round(28 * root.s), Math.round(28 * root.s))
                    }
                    MouseArea {
                        id: prevUserArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.selectUser(-1)
                    }
                }

                // Circular user avatar with crisp antialiased mask + hairline ring
                Item {
                    id: avatarCircle
                    width: Math.round(62 * root.s)
                    height: Math.round(62 * root.s)
                    anchors.centerIn: parent

                    Item {
                        id: avatarMask
                        anchors.fill: parent
                        visible: false
                        layer.enabled: true
                        Rectangle {
                            anchors.fill: parent
                            radius: width / 2
                            color: "#FFFFFF"
                        }
                    }

                    // Frosted monogram fallback when no ~/.face or AccountsService icon is available
                    Rectangle {
                        anchors.fill: parent
                        radius: height / 2
                        visible: avatarImg.status !== Image.Ready
                        gradient: Gradient {
                            GradientStop { position: 0.0; color: Qt.rgba(0.32, 0.40, 0.56, 0.72) }
                            GradientStop { position: 1.0; color: Qt.rgba(0.14, 0.18, 0.29, 0.78) }
                        }
                        border.width: 1
                        border.color: Qt.rgba(1, 1, 1, 0.34)

                        Text {
                            anchors.centerIn: parent
                            text: root.userInitials
                            font.family: root.displayFont
                            font.pixelSize: Math.round(23 * root.s)
                            font.weight: Font.Medium
                            color: Qt.rgba(1, 1, 1, 0.95)
                        }
                    }

                    Image {
                        id: avatarImg
                        anchors.fill: parent
                        source: root.currentUserIcon.length > 0 ? root.currentUserIcon : ""
                        fillMode: Image.PreserveAspectCrop
                        smooth: true
                        mipmap: true
                        visible: false
                    }

                    MultiEffect {
                        anchors.fill: parent
                        source: avatarImg
                        visible: avatarImg.status === Image.Ready
                        maskEnabled: true
                        maskSource: avatarMask
                        autoPaddingEnabled: false
                    }

                    Rectangle {
                        anchors.fill: parent
                        radius: height / 2
                        color: "transparent"
                        border.width: 1
                        border.color: Qt.rgba(1, 1, 1, 0.34)
                    }
                }

                // Next user button
                Item {
                    id: nextUserBtn
                    visible: root.hasMultipleUsers
                    width: Math.round(28 * root.s)
                    height: Math.round(28 * root.s)
                    anchors.right: parent.right
                    anchors.verticalCenter: parent.verticalCenter

                    FrostedGlass {
                        anchors.fill: parent
                        radius: height / 2
                        sourceX: authColumn.x + avatarRow.x + nextUserBtn.x
                        sourceY: authColumn.y + avatarRow.y + nextUserBtn.y
                        tint: nextUserArea.containsMouse ? Qt.rgba(1, 1, 1, 0.24) : Qt.rgba(1, 1, 1, 0.12)
                        borderColor: Qt.rgba(1, 1, 1, 0.26)
                    }
                    Image {
                        anchors.centerIn: parent
                        width: Math.round(14 * root.s)
                        height: Math.round(14 * root.s)
                        source: "icons/chevron-right.svg"
                        sourceSize: Qt.size(Math.round(28 * root.s), Math.round(28 * root.s))
                    }
                    MouseArea {
                        id: nextUserArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.selectUser(1)
                    }
                }
            }

            // Display name
            Item {
                id: nameWrap
                anchors.horizontalCenter: parent.horizontalCenter
                width: nameLabel.implicitWidth + Math.round(16 * root.s)
                height: nameLabel.implicitHeight + Math.round(4 * root.s)
                visible: root.hasUsers

                Text {
                    anchors.centerIn: parent
                    anchors.verticalCenterOffset: 1
                    text: nameLabel.text
                    font: nameLabel.font
                    color: Qt.rgba(0, 0, 0, 0.38)
                }

                Text {
                    id: nameLabel
                    anchors.centerIn: parent
                    text: root.displayUserName
                    font.family: root.bodyFont
                    font.pixelSize: Math.round(15 * root.s)
                    font.weight: Font.DemiBold
                    color: Qt.rgba(1, 1, 1, 0.96)
                }
            }

            // Fallback manual username field only when userModel is empty
            Item {
                id: manualUserPill
                visible: !root.hasUsers
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.round(228 * root.s)
                height: Math.round(34 * root.s)

                FrostedGlass {
                    anchors.fill: parent
                    radius: height / 2
                    sourceX: authColumn.x + manualUserPill.x
                    sourceY: authColumn.y + manualUserPill.y
                    tint: manualUserInput.activeFocus ? Qt.rgba(1, 1, 1, 0.24) : Qt.rgba(1, 1, 1, 0.16)
                    borderColor: manualUserInput.activeFocus ? Qt.rgba(1, 1, 1, 0.44) : Qt.rgba(1, 1, 1, 0.28)
                }

                TextInput {
                    id: manualUserInput
                    anchors.fill: parent
                    anchors.leftMargin: Math.round(15 * root.s)
                    anchors.rightMargin: Math.round(15 * root.s)
                    verticalAlignment: TextInput.AlignVCenter
                    horizontalAlignment: text.length > 0 ? TextInput.AlignLeft : TextInput.AlignHCenter
                    font.family: root.bodyFont
                    font.pixelSize: Math.round(13 * root.s)
                    color: "#FFFFFF"
                    selectionColor: Qt.rgba(root.accentColor.r, root.accentColor.g, root.accentColor.b, 0.45)
                    selectedTextColor: "#FFFFFF"
                    clip: true
                    Keys.onReturnPressed: passwordInput.forceActiveFocus()
                    Keys.onEnterPressed: passwordInput.forceActiveFocus()
                    Keys.onTabPressed: passwordInput.forceActiveFocus()

                    Text {
                        anchors.fill: parent
                        verticalAlignment: Text.AlignVCenter
                        horizontalAlignment: Text.AlignHCenter
                        text: "Username"
                        font.family: root.bodyFont
                        font.pixelSize: Math.round(13 * root.s)
                        color: Qt.rgba(1, 1, 1, 0.62)
                        visible: manualUserInput.text.length === 0
                    }
                }
            }

            // Frosted macOS password pill (with shake offset on failed auth)
            Item {
                id: passwordPill
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.round(230 * root.s)
                height: Math.round(35 * root.s)
                property real shakeOffset: 0
                transform: Translate { x: passwordPill.shakeOffset }

                SequentialAnimation {
                    id: shakeAnim
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: -10 * root.s; duration: 48; easing.type: Easing.OutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: 10 * root.s; duration: 54; easing.type: Easing.InOutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: -7 * root.s; duration: 50; easing.type: Easing.InOutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: 7 * root.s; duration: 48; easing.type: Easing.InOutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: -3 * root.s; duration: 44; easing.type: Easing.InOutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: 3 * root.s; duration: 42; easing.type: Easing.InOutQuad }
                    NumberAnimation { target: passwordPill; property: "shakeOffset"; to: 0; duration: 40; easing.type: Easing.OutQuad }
                }

                FrostedGlass {
                    anchors.fill: parent
                    radius: height / 2
                    sourceX: authColumn.x + passwordPill.x + passwordPill.shakeOffset
                    sourceY: authColumn.y + passwordPill.y
                    tint: root.loginFailed
                          ? Qt.rgba(1.0, 0.27, 0.23, 0.22)
                          : (passwordInput.activeFocus ? Qt.rgba(1, 1, 1, 0.22) : Qt.rgba(1, 1, 1, 0.16))
                    borderColor: root.loginFailed
                                 ? Qt.rgba(1.0, 0.35, 0.30, 0.55)
                                 : (passwordInput.activeFocus ? Qt.rgba(1, 1, 1, 0.44) : Qt.rgba(1, 1, 1, 0.28))
                }

                // Always mathematically centered on the pill regardless of Caps Lock / submit button margins
                Text {
                    id: passwordPlaceholder
                    readonly property bool showing: passwordInput.text.length === 0 && !root.loggingIn
                    anchors.centerIn: parent
                    text: "Enter Password"
                    font.family: root.bodyFont
                    font.pixelSize: Math.round(13 * root.s)
                    font.weight: Font.Normal
                    color: Qt.rgba(1, 1, 1, 0.66)
                    opacity: showing ? 1.0 : 0.0
                    scale: showing ? 1.0 : 0.86
                    transform: Translate {
                        y: passwordPlaceholder.showing ? 0 : -Math.round(3 * root.s)
                        Behavior on y { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                    }
                    visible: opacity > 0.01
                    Behavior on opacity { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                    Behavior on scale { NumberAnimation { duration: 220; easing.type: Easing.OutCubic } }
                }

                ListModel {
                    id: dotModel
                }

                function syncPasswordDots() {
                    var targetLen = passwordInput.text.length
                    while (dotModel.count < targetLen) {
                        dotModel.append({ "n": dotModel.count })
                    }
                    while (dotModel.count > targetLen) {
                        dotModel.remove(dotModel.count - 1)
                    }
                }

                // Popping password dots viewport (keeps newest dot visible when long)
                Item {
                    id: dotsViewport
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.leftMargin: Math.round(16 * root.s)
                    anchors.rightMargin: Math.round((root.capsLockOn ? 56 : 36) * root.s)
                    clip: true
                    visible: passwordInput.text.length > 0

                    Row {
                        id: dotsRow
                        anchors.verticalCenter: parent.verticalCenter
                        x: Math.min(0, dotsViewport.width - implicitWidth)
                        spacing: Math.round(6.5 * root.s)
                        Behavior on x { NumberAnimation { duration: 120; easing.type: Easing.OutCubic } }

                        Repeater {
                            model: dotModel
                            delegate: Item {
                                id: dotSlot
                                width: Math.max(6, Math.round(7.5 * root.s))
                                height: width
                                anchors.verticalCenter: parent.verticalCenter

                                Rectangle {
                                    id: dot
                                    anchors.fill: parent
                                    radius: width / 2
                                    color: "#FFFFFF"
                                    antialiasing: true
                                    scale: 0.15
                                    opacity: 0.0
                                    transform: Translate { id: dotLift; y: Math.round(4 * root.s) }

                                    ParallelAnimation {
                                        id: popAnim
                                        NumberAnimation {
                                            target: dot
                                            property: "scale"
                                            from: 0.15
                                            to: 1.0
                                            duration: 220
                                            easing.type: Easing.OutBack
                                            easing.overshoot: 2.3
                                        }
                                        NumberAnimation {
                                            target: dot
                                            property: "opacity"
                                            from: 0.0
                                            to: 1.0
                                            duration: 110
                                            easing.type: Easing.OutCubic
                                        }
                                        NumberAnimation {
                                            target: dotLift
                                            property: "y"
                                            from: Math.round(4 * root.s)
                                            to: 0
                                            duration: 190
                                            easing.type: Easing.OutCubic
                                        }
                                    }

                                    Component.onCompleted: popAnim.start()
                                }
                            }
                        }
                    }
                }

                // Real input handles keyboard, selection, paste, IME & security; visuals drawn by dotsRow above
                TextInput {
                    id: passwordInput
                    anchors.left: parent.left
                    anchors.right: parent.right
                    anchors.top: parent.top
                    anchors.bottom: parent.bottom
                    anchors.leftMargin: Math.round(16 * root.s)
                    anchors.rightMargin: Math.round((root.capsLockOn ? 56 : 36) * root.s)
                    verticalAlignment: TextInput.AlignVCenter
                    horizontalAlignment: TextInput.AlignLeft
                    echoMode: TextInput.Password
                    passwordCharacter: "\u2022"
                    font.family: root.bodyFont
                    font.pixelSize: Math.round(14 * root.s)
                    color: "transparent"
                    selectionColor: "transparent"
                    selectedTextColor: "transparent"
                    cursorVisible: false
                    cursorDelegate: Item { width: 0; height: 0 }
                    enabled: !root.loggingIn
                    clip: true

                    onTextChanged: {
                        passwordPill.syncPasswordDots()
                        if (text.length > 0 && root.loginFailed) {
                            root.loginFailed = false
                            root.statusMessage = ""
                        }
                    }

                    Keys.onReturnPressed: root.submitLogin()
                    Keys.onEnterPressed: root.submitLogin()
                    Keys.onEscapePressed: {
                        if (root.sessionMenuOpen) {
                            root.sessionMenuOpen = false
                        } else {
                            text = ""
                        }
                    }
                    Keys.onPressed: function(event) {
                        if (event.key === Qt.Key_PageUp) {
                            root.selectUser(-1)
                            event.accepted = true
                        } else if (event.key === Qt.Key_PageDown) {
                            root.selectUser(1)
                            event.accepted = true
                        }
                    }
                }

                // Inline Caps Lock symbol inside pill
                Image {
                    visible: root.capsLockOn && !root.loggingIn
                    width: Math.round(15 * root.s)
                    height: Math.round(15 * root.s)
                    source: "icons/capslock.svg"
                    sourceSize: Qt.size(Math.round(30 * root.s), Math.round(30 * root.s))
                    opacity: 0.85
                    anchors.verticalCenter: parent.verticalCenter
                    anchors.right: submitButton.left
                    anchors.rightMargin: Math.round(5 * root.s)
                }

                // Circular submit arrow button (fades in when password entered) / spinner
                Rectangle {
                    id: submitButton
                    width: Math.round(24 * root.s)
                    height: Math.round(24 * root.s)
                    radius: height / 2
                    anchors.right: parent.right
                    anchors.rightMargin: Math.round(5.5 * root.s)
                    anchors.verticalCenter: parent.verticalCenter
                    color: submitArea.pressed
                           ? Qt.rgba(1, 1, 1, 0.36)
                           : (submitArea.containsMouse ? Qt.rgba(1, 1, 1, 0.30) : Qt.rgba(1, 1, 1, 0.22))
                    border.width: 1
                    border.color: Qt.rgba(1, 1, 1, 0.30)
                    opacity: (passwordInput.text.length > 0 || root.loggingIn) ? 1.0 : 0.0
                    scale: (passwordInput.text.length > 0 || root.loggingIn) ? 1.0 : 0.80
                    visible: opacity > 0.01

                    Behavior on opacity { NumberAnimation { duration: 150; easing.type: Easing.OutCubic } }
                    Behavior on scale { NumberAnimation { duration: 160; easing.type: Easing.OutCubic } }

                    Image {
                        anchors.centerIn: parent
                        width: Math.round(13 * root.s)
                        height: Math.round(13 * root.s)
                        source: "icons/arrow-right.svg"
                        sourceSize: Qt.size(Math.round(26 * root.s), Math.round(26 * root.s))
                        visible: !root.loggingIn
                    }

                    // Minimal spinning arc while authenticating
                    Rectangle {
                        id: spinnerRing
                        anchors.centerIn: parent
                        width: Math.round(13 * root.s)
                        height: Math.round(13 * root.s)
                        radius: width / 2
                        color: "transparent"
                        border.width: Math.max(1.5, 1.8 * root.s)
                        border.color: Qt.rgba(1, 1, 1, 0.28)
                        visible: root.loggingIn

                        Rectangle {
                            width: Math.round(4 * root.s)
                            height: Math.round(4 * root.s)
                            radius: width / 2
                            color: "#FFFFFF"
                            anchors.top: parent.top
                            anchors.horizontalCenter: parent.horizontalCenter
                        }

                        RotationAnimator on rotation {
                            running: root.loggingIn
                            from: 0
                            to: 360
                            duration: 780
                            loops: Animation.Infinite
                        }
                    }

                    MouseArea {
                        id: submitArea
                        anchors.fill: parent
                        hoverEnabled: true
                        enabled: passwordInput.text.length > 0 && !root.loggingIn
                        cursorShape: Qt.PointingHandCursor
                        onClicked: root.submitLogin()
                    }
                }
            }

            // Fixed-height status line prevents vertical layout jump on error / sign-in
            Item {
                anchors.horizontalCenter: parent.horizontalCenter
                width: Math.round(260 * root.s)
                height: Math.round(18 * root.s)

                Text {
                    anchors.centerIn: parent
                    text: root.statusMessage
                    font.family: root.bodyFont
                    font.pixelSize: Math.round(12 * root.s)
                    font.weight: Font.Medium
                    color: root.loginFailed ? "#FF8A80" : Qt.rgba(1, 1, 1, 0.80)
                    opacity: root.statusMessage.length > 0 ? 1.0 : 0.0
                    Behavior on opacity { NumberAnimation { duration: 160 } }
                }
            }
        }

        // ─── Bottom-Center macOS Power Actions (Sleep / Restart / Shut Down) ─
        Row {
            id: powerRow
            anchors.bottom: parent.bottom
            anchors.bottomMargin: Math.round(28 * root.s)
            anchors.horizontalCenter: parent.horizontalCenter
            spacing: Math.round(38 * root.s)

            // Reusable circular action button
            component PowerButton: Column {
                id: pbtn
                property string iconSource: ""
                property string label: ""
                signal clicked()
                spacing: Math.round(7 * root.s)

                Item {
                    id: circleWrap
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: Math.round(42 * root.s)
                    height: Math.round(42 * root.s)
                    scale: pArea.pressed ? 0.92 : (pArea.containsMouse ? 1.06 : 1.0)
                    Behavior on scale { NumberAnimation { duration: 140; easing.type: Easing.OutCubic } }

                    FrostedGlass {
                        anchors.fill: parent
                        radius: height / 2
                        sourceX: powerRow.x + pbtn.x + circleWrap.x
                        sourceY: powerRow.y + pbtn.y + circleWrap.y
                        tint: pArea.pressed
                              ? Qt.rgba(1, 1, 1, 0.34)
                              : (pArea.containsMouse ? Qt.rgba(1, 1, 1, 0.25) : Qt.rgba(0.08, 0.10, 0.14, 0.34))
                        borderColor: pArea.containsMouse ? Qt.rgba(1, 1, 1, 0.48) : Qt.rgba(1, 1, 1, 0.34)
                        borderWidth: 1.2
                    }

                    Image {
                        anchors.centerIn: parent
                        width: Math.round(20 * root.s)
                        height: Math.round(20 * root.s)
                        source: pbtn.iconSource
                        sourceSize: Qt.size(Math.round(40 * root.s), Math.round(40 * root.s))
                        smooth: true
                        opacity: pArea.containsMouse ? 1.0 : 0.96
                    }

                    MouseArea {
                        id: pArea
                        anchors.fill: parent
                        hoverEnabled: true
                        cursorShape: Qt.PointingHandCursor
                        onClicked: pbtn.clicked()
                    }
                }

                Item {
                    anchors.horizontalCenter: parent.horizontalCenter
                    width: btnLabel.implicitWidth
                    height: btnLabel.implicitHeight

                    Text {
                        anchors.centerIn: parent
                        anchors.verticalCenterOffset: 1
                        text: pbtn.label
                        font: btnLabel.font
                        color: Qt.rgba(0, 0, 0, 0.38)
                    }

                    Text {
                        id: btnLabel
                        anchors.centerIn: parent
                        text: pbtn.label
                        font.family: root.bodyFont
                        font.pixelSize: Math.round(11.5 * root.s)
                        font.weight: Font.DemiBold
                        color: Qt.rgba(1, 1, 1, 0.94)
                    }
                }
            }

            PowerButton {
                visible: typeof sddm === "undefined" || !sddm || sddm.canSuspend
                iconSource: "icons/sleep.svg"
                label: "Sleep"
                onClicked: if (typeof sddm !== "undefined" && sddm) sddm.suspend()
            }

            PowerButton {
                visible: typeof sddm === "undefined" || !sddm || sddm.canReboot
                iconSource: "icons/restart.svg"
                label: "Restart"
                onClicked: if (typeof sddm !== "undefined" && sddm) sddm.reboot()
            }

            PowerButton {
                visible: typeof sddm === "undefined" || !sddm || sddm.canPowerOff
                iconSource: "icons/shutdown.svg"
                label: "Shut Down"
                onClicked: if (typeof sddm !== "undefined" && sddm) sddm.powerOff()
            }
        }
    }
}
