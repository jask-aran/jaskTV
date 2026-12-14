package app.opentv.shots

import app.opentv.ui.JaskLayoutPrototype
import app.opentv.ui.channels.MyTvPrototype

/** Every screen render. Names are `<screen>-<device>`; `tools/shots.sh mytv` renders the matching ones. */
object ShotList {
    val all: List<Shot> = listOf(
        Shot("browse-tv", Device.TV) { JaskLayoutPrototype(960, Device.TV.layout) },
        Shot("browse-phone", Device.PHONE) { JaskLayoutPrototype(384) },
        Shot("browse-tablet", Device.TABLET) { JaskLayoutPrototype(1280) },
        Shot("mytv-tv", Device.TV) { MyTvPrototype(960, layout = Device.TV.layout) },
        Shot("mytv-phone", Device.PHONE) { MyTvPrototype(384) },
        Shot("mytv-phone-empty", Device.PHONE) { MyTvPrototype(384, empty = true) },
        Shot("mytv-tablet", Device.TABLET) { MyTvPrototype(1280) },
        Shot("library-phone", Device.PHONE) { LibraryPrototype() },
        Shot("library-tv", Device.TV) { LibraryPrototype() },
    )
}
