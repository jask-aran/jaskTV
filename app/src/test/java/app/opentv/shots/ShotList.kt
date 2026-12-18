package app.opentv.shots

import android.view.KeyEvent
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
        Shot("filter-phone", Device.PHONE) { BrowseFilterPrototype(app.opentv.ui.SharedHave.SERVER) },
        Shot("filter-phone-genre", Device.PHONE) { BrowseFilterPrototype(app.opentv.ui.SharedHave.SERVER, "Drama") },
        Shot("filter-tablet", Device.TABLET) { BrowseFilterPrototype(app.opentv.ui.SharedHave.SERVER) },
        Shot("filter-tv", Device.TV) { BrowseFilterPrototype(app.opentv.ui.SharedHave.SERVER) },
        Shot("filter-tv-focus", Device.TV, keys = listOf(android.view.KeyEvent.KEYCODE_DPAD_DOWN, android.view.KeyEvent.KEYCODE_DPAD_DOWN, android.view.KeyEvent.KEYCODE_DPAD_RIGHT)) {
            BrowseFilterPrototype(app.opentv.ui.SharedHave.SERVER)
        },
        Shot("posters-tablet", Device.TABLET) { PosterMarksPrototype() },
        Shot("library-phone", Device.PHONE) { LibraryPrototype() },
        Shot("library-tablet", Device.TABLET) { LibraryPrototype() },
        Shot("library-tv", Device.TV) { LibraryPrototype() },
        Shot("library-phone-grid", Device.PHONE) { LibraryPrototype(LibraryShotPosition.GRID) },
        Shot("library-tablet-grid", Device.TABLET) { LibraryPrototype(LibraryShotPosition.GRID) },
        Shot("library-tv-grid", Device.TV) { LibraryPrototype(LibraryShotPosition.GRID) },
        Shot("library-phone-files", Device.PHONE) { LibraryPrototype(LibraryShotPosition.END) },
        Shot("library-phone-show", Device.PHONE) { LibraryShowPrototype() },
        Shot("library-phone-sources", Device.PHONE) { LibrarySourcesPrototype() },
        Shot("sources-phone", Device.PHONE) { ServerSourcesPrototype() },
        Shot("sources-phone-download", Device.PHONE) { ServerSourcesPrototype(app.opentv.ui.vod.SourceMode.DOWNLOAD) },
        Shot("sources-tv", Device.TV) { ServerSourcesPrototype() },
        Shot("library-tv-focus", Device.TV, keys = listOf(
            KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_RIGHT, KeyEvent.KEYCODE_DPAD_DOWN,
            KeyEvent.KEYCODE_DPAD_DOWN, KeyEvent.KEYCODE_DPAD_DOWN,
        )) { LibraryPrototype() },
    )
}
