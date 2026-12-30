#!/usr/bin/env python3
"""Checks the Android catalogue generator: completeness, failure on missing keys, plurals and generated files."""
import importlib.util
import json
import re
import shutil
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parent


def load_generator():
    spec = importlib.util.spec_from_file_location("gen_strings", HERE / "gen_strings.py")
    module = importlib.util.module_from_spec(spec)
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


gen = load_generator()


class GenStringsTest(unittest.TestCase):
    def test_every_android_key_has_all_five_locales_and_generated_resources_cover_them(self):
        ids, catalog = gen.load_catalog(ROOT / "i18n")
        self.assertEqual(ids, ["en", "es", "fr", "de", "pt-BR"])
        keys = set(catalog["en"])
        self.assertTrue(keys)
        for locale in ids:
            self.assertEqual(set(catalog[locale]), keys, locale)
            self.assertTrue(all(value.strip() for value in catalog[locale].values()), locale)
        rendered = gen.render(ids, catalog)
        for rel, content in rendered.items():
            if rel.endswith("strings.xml"):
                tree = ET.fromstring(content)
                names = {node.attrib["name"] for node in tree if node.tag in ("string", "plurals")}
                plural_bases = gen._plural_bases(catalog["en"])
                plural_keys = {f"{base}.{category}" for base, categories in plural_bases.items() for category in categories}
                expected = {key.replace(".", "_") for key in keys if key not in plural_keys}
                expected |= {base.replace(".", "_") for base in plural_bases}
                self.assertEqual(names, expected, rel)
                plurals = [node for node in tree if node.tag == "plurals"]
                self.assertEqual({node.attrib["name"] for node in plurals}, {"android_download_more_after", "android_notice_new_episodes"}, rel)
                for node in plurals:
                    self.assertEqual({item.attrib["quantity"] for item in node}, {"one", "other"}, rel)

    def test_missing_translation_fails_by_key_name(self):
        with tempfile.TemporaryDirectory() as tmp:
            i18n = Path(tmp) / "i18n"
            shutil.copytree(ROOT / "i18n", i18n)
            path = i18n / "android" / "fr.json"
            data = json.loads(path.read_text(encoding="utf-8"))
            del data["android.action.play"]
            path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            with self.assertRaises(ValueError) as caught:
                gen.load_catalog(i18n)
            self.assertIn("fr", str(caught.exception))
            self.assertIn("android.action.play", str(caught.exception))

    def test_missing_locale_file_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            i18n = Path(tmp) / "i18n"
            shutil.copytree(ROOT / "i18n", i18n)
            (i18n / "android" / "de.json").unlink()
            with self.assertRaises(ValueError) as caught:
                gen.load_catalog(i18n)
            self.assertIn("de.json", str(caught.exception))

    def test_extra_key_absent_from_english_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            i18n = Path(tmp) / "i18n"
            shutil.copytree(ROOT / "i18n", i18n)
            path = i18n / "android" / "es.json"
            data = json.loads(path.read_text(encoding="utf-8"))
            data["android.stray"] = "Sobrante"
            path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            with self.assertRaises(ValueError) as caught:
                gen.load_catalog(i18n)
            self.assertIn("android.stray", str(caught.exception))

    def test_placeholder_mismatch_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            i18n = Path(tmp) / "i18n"
            shutil.copytree(ROOT / "i18n", i18n)
            path = i18n / "android" / "es.json"
            data = json.loads(path.read_text(encoding="utf-8"))
            data["android.cast.playing_on"] = "Reproduciendo en la TV"
            path.write_text(json.dumps(data, ensure_ascii=False), encoding="utf-8")
            with self.assertRaises(ValueError) as caught:
                gen.load_catalog(i18n)
            self.assertIn("android.cast.playing_on", str(caught.exception))

    def test_plural_keys_become_android_plurals_and_typed_accessors(self):
        ids, catalog = gen.load_catalog(ROOT / "i18n")
        rendered = gen.render(ids, catalog)
        kotlin = rendered["android/src/Strings.kt"]
        self.assertIn("fun downloadMoreAfter(c: Context, count: Int): String", kotlin)
        self.assertIn("AppLanguage.plural(c, R.plurals.android_download_more_after, count)", kotlin)
        self.assertIn("fun noticeNewEpisodes(c: Context, count: Int): String", kotlin)
        self.assertIn("fun castPlayingOn(c: Context, tv: String): String", kotlin)
        self.assertNotIn("R.string.android_download_more_after", kotlin)
        self.assertEqual(kotlin.count("fun "), len([k for k in catalog["en"] if not k.endswith((".one", ".other"))]) + 2 + 1)

    def test_checked_in_generated_files_match_the_json(self):
        ids, catalog = gen.load_catalog(ROOT / "i18n")
        rendered = gen.render(ids, catalog)
        for rel, content in rendered.items():
            path = ROOT / rel
            self.assertTrue(path.is_file(), rel)
            self.assertEqual(path.read_text(encoding="utf-8"), content, f"{rel} is stale; run gen_strings.py")

    def test_german_tv_wording_is_grammatical_in_every_slot(self):
        _ids, catalog = gen.load_catalog(ROOT / "i18n")
        de = catalog["de"]
        self.assertEqual(de["android.notification.typing"], "Für einen TV tippen")
        tv = de["android.notice.the_tv"]
        self.assertEqual(tv, "den TV")
        for key, expected in [
            ("android.notice.type_for", "Für den TV tippen"),
            ("android.notice.sent_to", "An den TV gesendet"),
            ("android.notice.no_longer_waits", "Kein Text erreicht den TV mehr"),
            ("android.notice.could_not_reach", "Man konnte den TV nicht erreichen"),
        ]:
            self.assertEqual(de[key].replace("{{tv}}", tv), expected, key)
        self.assertEqual(de["android.notice.type_for"].replace("{{tv}}", de["android.notice.your_tv"]), "Für deinen TV tippen")

    def test_android_locale_reads_the_system_default_each_time(self):
        source = (HERE / "src" / "Language.kt").read_text(encoding="utf-8")
        self.assertNotIn("systemLocale", source)
        match = re.search(r"fun locale\(context: Context\): Locale \{(.*?)\n    \}", source, re.S)
        self.assertIsNotNone(match)
        self.assertIn("Locale.getDefault()", match.group(1))

    def test_android_player_errors_carry_language_free_markers(self):
        exo = (HERE / "src" / "ExoHost.kt").read_text(encoding="utf-8")
        activity = (HERE / "src" / "JaskActivity.kt").read_text(encoding="utf-8")
        self.assertIn('internal const val NET_ERROR = "NET: "', exo)
        self.assertIn('internal const val TIMEOUT_ERROR = "TIMEOUT: "', exo)
        self.assertIn('internal const val DEVICE_ERROR = "DEVICE: "', exo)
        for needle in [
            "NET_ERROR + Strings.exoCouldNotReach(context)",
            "TIMEOUT_ERROR + Strings.exoTimedOut(context)",
            "DEVICE_ERROR + Strings.exoNoDecoder(context)",
            "DEVICE_ERROR + Strings.exoUnsupportedFormat(context)",
            "DEVICE_ERROR + Strings.exoUnavailable(context)",
        ]:
            self.assertIn(needle, exo)
        self.assertIn("DEVICE_ERROR + Strings.exoUnavailable(it)", activity)

    def test_android_audio_label_checks_english_and_translated_channel_words_ignoring_case(self):
        exo = (HERE / "src" / "ExoHost.kt").read_text(encoding="utf-8")
        start = exo.index("if (kind == 1) {")
        block = exo[start:exo.index("lines += listOf(", start)]
        for needle in ['"Mono"', '"Stereo"', "label.contains(ch, ignoreCase = true)", "label.contains(it, ignoreCase = true)"]:
            self.assertIn(needle, block)


if __name__ == "__main__":
    unittest.main()
