// A stand-in for the Omarchy shell's PanelHero, with what the Cloudmail card uses of it (see BarWidget.qml): an
// icon, a title, under it a line the shell's own writes in capitals, and a control at the trailing edge.
import QtQuick

Item {
  id: hero
  property Component iconComponent: null
  property string title: ""
  property string meta: ""
  property color foreground: "white"
  property real iconOpacity: 1.0
  property Component trailingControl: null
  implicitHeight: Math.max(labels.implicitHeight, trailing.implicitHeight)
  Loader { sourceComponent: hero.iconComponent; opacity: hero.iconOpacity }
  Column {
    id: labels
    Text { textFormat: Text.PlainText; text: hero.title; color: hero.foreground }
    Text { textFormat: Text.PlainText; text: hero.meta.toUpperCase(); color: hero.foreground }
  }
  Loader { id: trailing; sourceComponent: hero.trailingControl; anchors.right: parent.right }
}
