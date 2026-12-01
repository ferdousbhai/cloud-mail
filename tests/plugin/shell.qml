// The shell bin/check-plugin runs the widget in. It says how the widget stands, whether it is lit or dimmed, whether
// its timer runs, its label and what its tooltip reads, each time any of them changes ("standing: …"); every text
// the card holds, in the order it is read, each time that changes ("card: …"); and each command the widget hands
// the bar to run ("ran: …"). A text the card would read as markup is said as RICH(…), which the script takes for a
// failure.
//
// The script speaks to it through a file, cloudmail-test in the runtime directory: "check" has the widget look at
// the mail again, as its timer and an opened card do, and "click <text>" clicks the button or the row that reads so.
import QtQuick
import Quickshell
import Quickshell.Io
import "plugin"

ShellRoot {
  id: shell

  // What the widget uses of the bar. Only beside the stand-ins: the shell's own WidgetButton asks a bar for more.
  QtObject {
    id: bar
    function run(command) { console.log("ran: " + command) }
  }

  Widget {
    id: widget
    bar: Quickshell.env("CLOUDMAIL_TEST_BAR") === "1" ? bar : null
    readonly property var button: {
      for (let i = 0; i < children.length; i++) if (children[i].tooltipText !== undefined) return children[i]
      return null
    }
    // The one timer the widget has, which is not among its children.
    readonly property var timer: {
      for (let i = 0; i < resources.length; i++) if (resources[i] instanceof Timer) return resources[i]
      return null
    }
    readonly property string shown_: stand + (button.active ? " lit" : "") + (button.dimmed ? " dim" : "")
      + (timer && timer.running ? " timed" : "") + " | " + button.text + " | " + button.tooltipText
    onShown_Changed: console.log("standing: " + shown_)
    Component.onCompleted: {
      console.log("timer: every " + (timer ? timer.interval / 1000 : 0) + " s" + (timer && timer.repeat ? ", repeating" : ""))
      console.log("standing: " + shown_)
    }
    // Each answer, so that the script can wait for one that changes nothing on show.
    onCheckedAtChanged: console.log("looked: " + (++shell.looks))
  }
  property int looks: 0

  // An icon is a glyph of the icon font, and says nothing here.
  function glyphs(text) { return /^[-\u{F0000}-\u{10FFFF}\s]+$/u.test(text) }

  // Every text under item that is shown, as it reads.
  function texts(item, out) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      if (child instanceof Text && child.text !== "" && !shell.glyphs(child.text))
        out.push(child.textFormat === Text.PlainText ? child.text : "RICH(" + child.text + ")")
      shell.texts(child, out)
    }
    return out
  }

  // The first shown thing under item that reads label and can be clicked: a button, or a row with a mouse area
  // over its lines.
  function click(item, label, area) {
    for (let i = 0; i < item.children.length; i++) {
      var child = item.children[i]
      if (!child.visible) continue
      var over = area
      for (let j = 0; j < item.children.length; j++) if (item.children[j] instanceof MouseArea) over = item.children[j]
      if (child.text === label) {
        if (typeof child.clicked === "function") { child.clicked(); return true }
        if (over) { over.clicked(null); return true }
      }
      if (shell.click(child, label, over)) return true
    }
    return false
  }

  property string card: ""
  onCardChanged: console.log("card: " + card)
  // Here, not in the widget.
  Timer {
    interval: 100
    repeat: true
    running: true
    onTriggered: shell.card = shell.texts(widget.panel, []).join(" | ")
  }

  FileView {
    id: asked
    path: Quickshell.env("XDG_RUNTIME_DIR") + "/cloudmail-test"
    watchChanges: true
    printErrors: false
    onFileChanged: reload()
    onLoaded: {
      var what = asked.text().trim()
      if (what.indexOf("check") === 0) widget.check()
      else if (what.indexOf("click ") === 0 && !shell.click(widget.panel, what.slice(6), null)) console.log("ran: nothing reads " + what.slice(6))
    }
  }
}
