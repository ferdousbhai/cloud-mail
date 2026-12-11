// What drops from the bar on a click on Cloudmail: a line that sums it up, the newest unread threads as who wrote
// and the subject, how many more there are, and the buttons that open the app (or, with no cloudmail installed, the
// page that says how to install it). Everything it shows it is handed by the widget (Widget.qml), which also runs
// what its buttons ask for.
//
// It shows who wrote and about what, never what was written, and has nothing that marks mail read, archives it or
// screens a sender: that is the app, which a click on a thread opens.
//
// Senders and subjects are other people's to choose. Every text here is Plain, which never reads its words as
// markup, and what is handed to one of the shell's own components is the widget's own words
// (bin/check-plugin checks each text the card ends up holding).
pragma ComponentBehavior: Bound
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

Column {
  id: card

  // The widget: how the mail stands, its words, and openApp, openScreener and openInstallPage.
  required property var widget
  required property var words

  readonly property color ink: Commons.Color.popups.text
  readonly property real faint: 0.6

  spacing: Style.space(12)

  component Plain: Text {
    textFormat: Text.PlainText
    color: card.ink
    font.family: Style.font.family
    font.pixelSize: Style.font.body
    elide: Text.ElideRight
    maximumLineCount: 1
  }

  PanelHero {
    width: parent.width
    title: card.words.t("card.title")
    meta: card.widget.summary
    foreground: card.ink
    iconOpacity: card.widget.quiet ? 0.5 : 1
    // With no thread listed, the app opens from beside the summary: no row of its own to leave empty.
    trailingControl: card.widget.stand !== "missing" && card.widget.threads.length === 0 ? openButton : null
    iconComponent: Component {
      Plain {
        text: card.widget.glyph
        font.pixelSize: Style.font.display
        // The bar's own sign that something wants a look.
        color: card.widget.wanted ? Commons.Color.urgent : card.ink
      }
    }
  }

  Column {
    visible: card.widget.threads.length > 0
    width: parent.width
    spacing: Style.space(2)

    PanelSeparator { foreground: card.ink }
    Item { width: 1; height: Style.space(6) }

    // The unread threads, newest first. A click opens the app, where reading one is what marks it read.
    Repeater {
      model: card.widget.threads

      delegate: Rectangle {
        id: thread
        required property var modelData

        width: card.width
        height: lines.implicitHeight + Style.space(10)
        radius: Style.cornerRadius
        color: threadMouse.containsMouse ? Style.hoverFill : "transparent"

        Column {
          id: lines
          anchors.left: parent.left
          anchors.right: parent.right
          anchors.leftMargin: Style.spacing.controlPaddingX
          anchors.rightMargin: Style.spacing.controlPaddingX
          anchors.verticalCenter: parent.verticalCenter
          spacing: Style.space(1)

          Plain {
            width: parent.width
            text: thread.modelData.from || card.words.t("card.nobody")
            font.bold: true
          }
          Plain {
            width: parent.width
            text: thread.modelData.subject || card.words.t("card.no subject")
            opacity: 0.8
          }
        }
        MouseArea {
          id: threadMouse
          anchors.fill: parent
          hoverEnabled: true
          cursorShape: Qt.PointingHandCursor
          onClicked: card.widget.openApp()
        }
      }
    }
    Plain {
      visible: card.widget.more > 0
      width: parent.width
      topPadding: Style.space(4)
      leftPadding: Style.spacing.controlPaddingX
      text: card.widget.moreText
      font.pixelSize: Style.font.bodySmall
      opacity: card.faint
    }
  }

  Plain {
    visible: card.widget.stand === "ok" && card.widget.partial
    width: parent.width
    text: card.words.t("card.partial")
    font.pixelSize: Style.font.bodySmall
    opacity: card.faint
    wrapMode: Text.WordWrap
    maximumLineCount: 2
  }
  Plain {
    visible: card.widget.stand === "missing" || card.widget.stand === "setup"
    width: parent.width
    text: card.words.t(card.widget.stand === "missing" ? "card.missing" : "card.setup")
    opacity: card.faint
    wrapMode: Text.WordWrap
    maximumLineCount: 2
  }
  // In a row of its own, under the line that says why: beside the summary it would leave no room for it.
  Button {
    visible: card.widget.stand === "missing"
    text: card.words.t("card.install")
    bordered: true
    foreground: card.ink
    onClicked: card.widget.openInstallPage()
  }

  // Only when no thread is listed: a click on any of them opens the app already.
  Component {
    id: openButton
    Button {
      text: card.words.t("card.open")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.openApp()
    }
  }

  Flow {
    visible: card.widget.stand === "ok" && card.widget.waiting > 0
    width: parent.width
    spacing: Style.space(6)

    Button {
      visible: card.widget.stand === "ok" && card.widget.waiting > 0
      text: card.words.t("card.screener")
      bordered: true
      foreground: card.ink
      onClicked: card.widget.openScreener()
    }
  }
}
