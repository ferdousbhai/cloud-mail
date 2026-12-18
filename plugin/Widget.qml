// Cloudmail in the bar: how many unread threads the Inbox has, lit when there is unread mail or a sender waiting
// in the Screener. Nothing here talks to a mail service: the widget asks the `cloudmail` command (check.sh), which
// is what the app and its command line read mail with, as the bar starts, every fifteen minutes after that, and when
// its card is opened. With no cloudmail installed or no account set up there is nothing to ask again, and the
// timer stops until the card is next opened.
//
// A click drops a card from the bar (Card.qml): one line that sums it up, the newest unread threads as who wrote
// and the subject, and buttons that open the app, or with no cloudmail installed the page that says how to install
// it. It shows senders and subjects only, never a word of a message, and nothing in it marks mail read, archives it
// or screens a sender.
//
// What the command prints is other people's words: every field is checked for its type, cut to a line of bounded
// length, and shown as plain text; none of it is ever part of a command.
import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui

BarWidget {
  id: root
  moduleName: "ferdousbhai.cloudmail"
  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  // Seconds between two looks at the mail while an account is set up.
  readonly property int period: 900
  // An open card asks again unless the last answer is younger than this, in seconds.
  readonly property int freshFor: 15
  // What the card lists at most, and how long a sender or a subject may be.
  readonly property int threadsShown: 6
  readonly property int lineLength: 100
  // The threads check.sh asks for: a count that reaches it is shown as "99+".
  readonly property int asked: 100
  // More than this from the command is not read at all.
  readonly property int answerLimit: 2000000

  // checking: no answer yet. missing: no cloudmail command. setup: Cloudmail is not set up.
  // ok: the last look worked. trouble: it did not, and `trouble` says how (signin, offline, failed); what the look
  // before it found stays on show.
  property string stand: "checking"
  property string trouble: ""
  // Unread threads in the Inbox, newest first: [{ from, subject }], at most threadsShown; `unread` counts them all.
  property var threads: []
  property int unread: 0
  // Senders waiting in the Screener.
  property int waiting: 0
  // The Screener could not be read; the rest is shown.
  property bool partial: false
  property real checkedAt: 0

  readonly property bool capped: unread >= asked
  readonly property int more: Math.max(0, unread - threads.length)
  // Something here wants a look, as far as the last good answer knows.
  readonly property bool wanted: stand === "ok" && (unread > 0 || waiting > 0)
  readonly property bool quiet: stand !== "ok"

  // The widget's words, in the language picked in Omarchy and followed as it changes (i18n/en.json).
  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  // One line of someone else's text: line ends, tabs and control characters are a space, and it is cut.
  function line(text) {
    if (typeof text !== "string") return ""
    // and marks that turn the direction of the text around are dropped
    var flat = text.replace(/[\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "")
      .replace(/[\u0000-\u001f\u007f-\u009f\u2028\u2029\s]+/g, " ").trim()
    if (flat.length <= lineLength) return flat
    var letters = Array.from(flat.slice(0, lineLength * 4))
    return letters.length > lineLength ? letters.slice(0, lineLength - 1).join("") + "…" : flat
  }

  function sameThreads(a, b) {
    if (a.length !== b.length) return false
    for (let i = 0; i < a.length; i++) {
      if (a[i].from !== b[i].from || a[i].subject !== b[i].subject) return false
    }
    return true
  }

  // One command's answer from check.sh: { ok, data } when the command worked, else { ok: false, code, kind }
  // from the error it printed. A part that is missing or is no JSON is a failure of no particular kind.
  function answer(out, status, err) {
    if (String(status).trim() === "0") {
      try {
        const envelope = JSON.parse(out)
        if (envelope && envelope.ok === true && envelope.data !== undefined && envelope.data !== null) {
          return { ok: true, data: envelope.data }
        }
      } catch (e) {}
      return { ok: false, code: "", kind: "" }
    }
    var failure = { ok: false, code: "", kind: String(status).trim() === "124" ? "unavailable" : "" }
    try {
      const error = JSON.parse(err).error
      if (error && typeof error.code === "string") failure.code = error.code
      if (error && typeof error.kind === "string") failure.kind = error.kind
    } catch (e) {}
    return failure
  }

  // What a failed look is called: by the error's kind, or by its code where a Cloudmail names no kind.
  function named(failure) {
    if (failure.kind === "auth" || failure.code === "unauthorized") return "signin"
    if (failure.kind === "unavailable" || failure.code === "network_error" || failure.code === "api_error") return "offline"
    return "failed"
  }

  function took(text) {
    checkedAt = Date.now()
    text = String(text)
    if (text.trim() === "missing") { stand = "missing"; forget(); return }
    var parts = text.length > answerLimit ? [] : text.split("\u001e")
    var first = answer(parts[0], parts[1], parts[2])
    if (!first.ok) {
      if (first.code === "not_configured") { stand = "setup"; forget(); return }
      trouble = named(first)
      // What was known before the first good answer is nothing.
      stand = "trouble"
      return
    }
    var inboxData = null
    var screenerOk = false
    var screenerCount = 0
    if (Array.isArray(first.data)) {
      inboxData = first.data
      const screener = parts.length > 5 ? answer(parts[3], parts[4], parts[5]) : { ok: false }
      screenerOk = screener.ok && Array.isArray(screener.data)
      screenerCount = screenerOk ? screener.data.length : 0
    } else if (typeof first.data === "object" && Array.isArray(first.data.inbox)) {
      inboxData = first.data.inbox
      screenerOk = first.data.screener_ok !== false && Array.isArray(first.data.screener)
      screenerCount = screenerOk ? first.data.screener.length : 0
    } else {
      trouble = "failed"
      stand = "trouble"
      return
    }
    var top = []
    var count = 0
    var limit = Math.min(inboxData.length, asked)
    for (let i = 0; i < limit; i++) {
      const t = inboxData[i]
      if (!t || typeof t !== "object" || Array.isArray(t) || t.unread === false) continue
      count++
      const at = Number(t.last_at) || 0
      if (top.length < threadsShown || at > top[top.length - 1].at) {
        let pos = top.length
        while (pos > 0 && at > top[pos - 1].at) pos--
        top.splice(pos, 0, { at: at, t: t })
        if (top.length > threadsShown) top.pop()
      }
    }
    var found = []
    for (let i = 0; i < top.length; i++) {
      const t = top[i].t
      const from = t.from && typeof t.from === "object" ? t.from : {}
      found.push({ from: line(from.name) || line(from.email), subject: line(t.subject) })
    }
    if (!sameThreads(threads, found)) threads = found
    unread = count
    waiting = screenerCount
    partial = !screenerOk
    trouble = ""
    stand = "ok"
  }

  function forget() {
    if (threads.length > 0) threads = []
    unread = 0
    waiting = 0
    partial = false
    trouble = ""
  }

  // The plugin's own folder, for the two scripts it runs.
  readonly property string here: decodeURIComponent(Qt.resolvedUrl(".").toString().replace(/^file:\/\//, "").replace(/\/+$/, ""))

  function check() { if (!checking.running) checking.running = true }
  Process {
    id: checking
    running: true
    command: ["sh", root.here + "/check.sh"]
    stdout: StdioCollector { onStreamFinished: root.took(text) }
  }
  // The bar shows a number that lives, so it is asked for again, slowly, and only while there is an account to
  // ask about: with none, or with no cloudmail, opening the card is what asks.
  Timer {
    interval: root.period * 1000
    repeat: true
    running: root.stand !== "missing" && root.stand !== "setup"
    onTriggered: root.check()
  }

  // The card, open or not; the shell closes it by close() on a click anywhere else.
  property bool popupOpen: false
  function close() { popupOpen = false }
  onPopupOpenChanged: if (popupOpen && Date.now() - checkedAt > freshFor * 1000) check()

  function counted(n) { return Commons.I18n.formatNumber(n) }

  // The card's one line under its title, and the tooltip's words.
  readonly property string summary: {
    if (stand === "missing") return strings.t("summary.missing")
    if (stand === "setup") return strings.t("summary.setup")
    if (stand === "checking") return strings.t("summary.checking")
    if (stand === "trouble") return strings.t("trouble." + trouble)
    var mail = strings.tn("summary.unread", unread).arg(capped ? counted(asked - 1) + "+" : counted(unread))
    var senders = strings.tn("summary.waiting", waiting).arg(counted(waiting))
    if (unread > 0 && waiting > 0) return strings.t("summary.both").arg(mail).arg(senders)
    if (unread > 0) return mail
    if (waiting > 0) return senders
    return strings.t("summary.none")
  }
  readonly property string moreText: strings.t("card.more").arg(counted(more) + (capped ? "+" : ""))

  // What the card's buttons run: open.sh with one fixed word. Nothing read from the mail is part of a command.
  function quoted(text) {
    return "'" + String(text).replace(/'/g, "'\\''") + "'"
  }
  function run(command) {
    popupOpen = false
    if (root.bar) root.bar.run(command)
  }
  function openApp() { run("bash " + quoted(here + "/open.sh") + " app") }
  function openScreener() { run("bash " + quoted(here + "/open.sh") + " screener") }
  // With no cloudmail, the page that says how to install it, in the browser. A fixed address: nothing from settings,
  // the environment or a command's output is part of what runs.
  readonly property string installPage: "https://github.com/ferdousbhai/cloudmail#install"
  function openInstallPage() {
    popupOpen = false
    Quickshell.execDetached(["xdg-open", installPage])
  }

  // The glyph says how it stands without the colour: a letter for unread mail, its outline for none, struck
  // through where there is no account, and with a mark where the mail could not be checked.
  readonly property string glyph: stand === "missing" || stand === "setup" ? "󱏤"
    : stand === "trouble" ? "󰛏"
    : unread > 0 ? "󰇮" : "󰇰"

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.unread > 0 ? root.glyph + " " + (root.capped ? root.counted(root.asked - 1) + "+" : root.counted(root.unread)) : root.glyph
    // The bar's own active colour, as the Agents and Microphone widgets turn: something here wants a look.
    active: root.wanted
    dimmed: root.quiet
    // The widget's own words and numbers only: nothing of the mail is in the tooltip.
    tooltipText: strings.t("tooltip").arg(root.summary)
    onPressed: function(mouseButton) {
      if (mouseButton === Qt.LeftButton) root.popupOpen = !root.popupOpen
    }
  }

  // The card's content, for whoever looks at it without the popup around it.
  property alias panel: card

  PopupCard {
    id: popup
    anchorItem: root
    bar: root.bar
    owner: root
    open: root.popupOpen
    contentWidth: popup.fittedContentWidth(Style.space(340))
    contentHeight: popup.fittedContentHeight(card.implicitHeight)

    // On a screen too short for everything, the card scrolls.
    Flickable {
      anchors.fill: parent
      contentWidth: width
      contentHeight: card.implicitHeight
      clip: true
      boundsBehavior: Flickable.StopAtBounds
      flickableDirection: Flickable.VerticalFlick
      interactive: contentHeight > height

      Card {
        id: card
        width: parent.width
        widget: root
        words: strings
      }
    }
  }
}
