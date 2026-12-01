// The shell tests/plugin/preview.sh draws the widget in: a strip of bar with the widget at its right, and under
// it the card as a click would drop it, on the Omarchy shell's own components and the theme of the day. The widget
// asks the script's stand-in cloudmail as it starts; the picture is saved once it has its answer, and the shell quits.
import QtQuick
import Quickshell
import qs.Commons
import qs.Commons as Commons
import "plugin"

ShellRoot {
  id: shell
  property int step: 0
  // How many pixels of picture one pixel of the bar is.
  readonly property real scale: Number(Quickshell.env("CLOUDMAIL_PREVIEW_SCALE")) || 4

  FloatingWindow {
    implicitWidth: 420
    implicitHeight: 760
    color: Commons.Color.background

    Rectangle {
      id: frame
      width: 400
      height: strip.height + sheet.height + 32
      color: Commons.Color.background

      Rectangle {
        id: strip
        width: parent.width
        height: Style.bar.sizeHorizontal + 8
        color: (Commons.Color.bar && Commons.Color.bar.background) ? Commons.Color.bar.background : "#16161e"
        Widget {
          id: widget
          height: Style.bar.sizeHorizontal
          anchors.verticalCenter: parent.verticalCenter
          anchors.right: parent.right
          anchors.rightMargin: 28
        }
      }
      Rectangle {
        id: sheet
        x: 20
        y: strip.height + 12
        width: 360
        height: card.implicitHeight + 32
        radius: Style.cornerRadius
        color: Commons.Color.popups.background
        border.color: Commons.Color.popups.border
        border.width: 1
        Card {
          id: card
          x: 16
          y: 16
          width: parent.width - 32
          widget: widget
          words: strings
        }
      }
    }
  }
  Commons.Translations { id: strings; directory: Qt.resolvedUrl("plugin/i18n") }

  Timer {
    interval: 500
    repeat: true
    running: true
    onTriggered: {
      shell.step++
      if (widget.stand === "checking" && shell.step < 20) return
      if (shell.step < 3) return
      running = false
      frame.grabToImage(function(result) {
        result.saveToFile(Quickshell.env("CLOUDMAIL_PREVIEW_OUT"))
        console.log("PREVIEW_SAVED " + widget.stand)
        Qt.quit()
      }, Qt.size(Math.round(frame.width * shell.scale), Math.round(frame.height * shell.scale)))
    }
  }
}
