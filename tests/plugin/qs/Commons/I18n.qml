// A stand-in for the Omarchy shell's I18n, with what the Cloudmail widget uses of it (see ../Ui/BarWidget.qml): the
// shell's own writes a number in the digits of the language picked in Omarchy.
pragma Singleton
import QtQuick

QtObject {
  function formatNumber(value, decimals) { return String(value) }
}
