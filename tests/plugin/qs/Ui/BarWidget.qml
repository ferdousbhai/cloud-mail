// A stand-in for the Omarchy shell's BarWidget, with what the Cloudmail widget uses of it: bin/check-plugin lints
// and runs the widget against it, where there is no Omarchy shell.
import QtQuick

Item {
  property string moduleName: ""
  property var bar: null
}
