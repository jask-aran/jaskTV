#!/usr/bin/env python3
"""Build Android string resources and the typed Strings helper from clients/rune/i18n/android.

The five locale files share the app's locales.json and flat JSON shape, so Android notifications,
actions, shortcuts and player errors use the same English source keys as the Rust catalogue.
Every English key must appear in all five locales with the same {{placeholders}}; a base with
.one and .other becomes an Android <plurals>. Run by tools/rune-android.sh before aapt2/kotlinc.
"""
from __future__ import annotations

import json
import re
import sys
from pathlib import Path

PLURAL_CATEGORIES = ("zero", "one", "two", "few", "many", "other")
ANDROID_DIRS = {"en": "values", "es": "values-es", "fr": "values-fr", "de": "values-de", "pt-BR": "values-pt-rBR"}
KOTLIN_KEYWORDS = {
    "as", "break", "class", "continue", "do", "else", "false", "for", "fun", "if", "in", "interface",
    "is", "null", "object", "package", "return", "super", "this", "throw", "true", "try", "typealias",
    "typeof", "val", "var", "when", "while", "by", "catch", "constructor", "delegate", "dynamic",
    "field", "file", "finally", "get", "import", "init", "param", "property", "receiver", "set",
    "setparam", "value", "where", "actual", "abstract", "annotation", "companion", "const", "crossinline",
    "data", "enum", "expect", "external", "final", "infix", "inline", "inner", "internal", "lateinit",
    "noinline", "open", "operator", "out", "override", "private", "protected", "public", "reified",
    "sealed", "suspend", "tailrec", "vararg", "it",
}
PLACEHOLDER = re.compile(r"\{\{([a-zA-Z_][a-zA-Z0-9_]*)\}\}")


def load_catalog(i18n_dir: Path) -> tuple[list[str], dict[str, dict[str, str]]]:
    """Reads the android layer for every locale listed in locales.json and checks completeness."""
    manifest = json.loads((i18n_dir / "locales.json").read_text(encoding="utf-8"))
    ids = [entry["id"] for entry in manifest["locales"]]
    if not ids:
        raise ValueError("locales.json lists no locales")
    if "android" not in manifest.get("layers", []):
        raise ValueError("locales.json does not list the android layer")
    catalog: dict[str, dict[str, str]] = {}
    for locale_id in ids:
        path = i18n_dir / "android" / f"{locale_id}.json"
        if not path.is_file():
            raise ValueError(f"{path}: missing locale file")
        data = json.loads(path.read_text(encoding="utf-8"))
        if not isinstance(data, dict) or not all(isinstance(k, str) and isinstance(v, str) and v for k, v in data.items()):
            raise ValueError(f"{path}: expected a flat object of non-empty strings")
        catalog[locale_id] = data
    source = catalog[ids[0]]
    if not source:
        raise ValueError("en android table is empty")
    for key in source:
        _check_key(key, ids[0])
    for locale_id in ids[1:]:
        locale = catalog[locale_id]
        missing = sorted(set(source) - set(locale))
        if missing:
            raise ValueError(f"{locale_id}: missing keys: {', '.join(missing)}")
        extra = sorted(set(locale) - set(source))
        if extra:
            raise ValueError(f"{locale_id}: keys absent from {ids[0]}: {', '.join(extra)}")
        for key, english in source.items():
            if set(PLACEHOLDER.findall(locale[key])) != set(PLACEHOLDER.findall(english)):
                raise ValueError(f"{locale_id}: placeholders differ for {key}")
    return ids, catalog


def _check_key(key: str, locale_id: str) -> None:
    if not key.startswith("android."):
        raise ValueError(f"{locale_id}: Android keys must start with android.: {key}")
    for part in key.split("."):
        if not part or not (part[0].islower() and all(c.islower() or c.isdigit() or c == "_" for c in part)):
            raise ValueError(f"{locale_id}: bad key {key}")


def _plural_bases(source: dict[str, str]) -> dict[str, tuple[str, ...]]:
    bases: dict[str, list[str]] = {}
    for key in source:
        base, _, suffix = key.rpartition(".")
        if base and suffix in PLURAL_CATEGORIES:
            bases.setdefault(base, []).append(suffix)
    return {base: tuple(c for c in PLURAL_CATEGORIES if c in items) for base, items in sorted(bases.items()) if "other" in items}


def _placeholders(text: str) -> list[str]:
    seen: list[str] = []
    for name in PLACEHOLDER.findall(text):
        if name not in seen:
            seen.append(name)
    return seen


def _kotlin_name(key: str) -> str:
    name = key.removeprefix("android.")
    parts = [p for p in name.replace(".", "_").split("_") if p]
    camel = parts[0] + "".join(p[:1].upper() + p[1:] for p in parts[1:])
    if camel in KOTLIN_KEYWORDS:
        camel += "Text"
    return camel


def _resource_name(key: str) -> str:
    return key.replace(".", "_")


def _android_escape(text: str) -> str:
    out: list[str] = []
    for ch in text:
        if ch == "\\":
            out.append("\\\\")
        elif ch == "'":
            out.append("\\'")
        elif ch == '"':
            out.append('\\"')
        elif ch == "\n":
            out.append("\\n")
        elif ch == "\t":
            out.append("\\t")
        elif ch == "&":
            out.append("&amp;")
        elif ch == "<":
            out.append("&lt;")
        elif ch == ">":
            out.append("&gt;")
        else:
            out.append(ch)
    return "".join(out)


def _strings_xml(strings: dict[str, str], plurals: dict[str, dict[str, str]]) -> str:
    lines = ['<?xml version="1.0" encoding="utf-8"?>', "<resources>"]
    entries: list[tuple[str, str]] = []
    for key, value in strings.items():
        entries.append((_resource_name(key), f'    <string name="{_resource_name(key)}" formatted="false">{_android_escape(value)}</string>'))
    for base, forms in plurals.items():
        body = [f'    <plurals name="{_resource_name(base)}">']
        for category in PLURAL_CATEGORIES:
            if category in forms:
                body.append(f'        <item quantity="{category}">{_android_escape(forms[category])}</item>')
        body.append("    </plurals>")
        entries.append((_resource_name(base), "\n".join(body)))
    entries.sort(key=lambda item: item[0])
    names = [name for name, _ in entries]
    if len(names) != len(set(names)):
        raise ValueError("duplicate Android resource names")
    lines.extend(text for _, text in entries)
    lines.append("</resources>")
    return "\n".join(lines) + "\n"


def _placeholder_params(english: str) -> list[str]:
    names = _placeholders(english)
    for name in names:
        if name in KOTLIN_KEYWORDS:
            raise ValueError(f"placeholder is a Kotlin keyword: {name}")
    return names


def _strings_kt(source: dict[str, str], plural_bases: dict[str, tuple[str, ...]]) -> str:
    functions: list[str] = []
    plural_keys = {f"{base}.{category}" for base, categories in plural_bases.items() for category in categories}
    for key, english in sorted(source.items()):
        if key in plural_keys or key in plural_bases:
            continue
        placeholders = _placeholder_params(english)
        params = ["c: Context"] + [f"{name}: String" for name in placeholders]
        args = [f'"{name}" to {name}' for name in placeholders]
        call = f"AppLanguage.text(c, R.string.{_resource_name(key)})"
        value = f"fill({call}, arrayOf({', '.join(args)}))" if args else call
        functions.append(f"    fun {_kotlin_name(key)}({', '.join(params)}): String = {value}")
    for base in sorted(plural_bases):
        if base in source:
            raise ValueError(f"plural base collides with a string key: {base}")
        placeholders = _placeholder_params(source[f"{base}.other"])
        others = [name for name in placeholders if name != "count"]
        params = ["c: Context", "count: Int"] + [f"{name}: String" for name in others]
        args = ['"count" to count.toString()'] if "count" in placeholders else []
        args += [f'"{name}" to {name}' for name in others]
        call = f"AppLanguage.plural(c, R.plurals.{_resource_name(base)}, count)"
        value = f"fill({call}, arrayOf({', '.join(args)}))" if args else call
        functions.append(f"    fun {_kotlin_name(base)}({', '.join(params)}): String = {value}")
    return (
        "// Generated by clients/rune/android/gen_strings.py from clients/rune/i18n/android. Do not edit.\n"
        "package app.jasktv.rune\n\n"
        "import android.content.Context\n\n"
        "internal object Strings {\n"
        + "\n".join(functions)
        + "\n\n"
        "    private fun fill(text: String, args: Array<out Pair<String, String>>): String {\n"
        "        var out = text\n"
        "        for ((name, value) in args) out = out.replace(\"{{\" + name + \"}}\", value)\n"
        "        return out\n"
        "    }\n}\n"
    )


def render(ids: list[str], catalog: dict[str, dict[str, str]]) -> dict[str, str]:
    """Returns output paths relative to clients/rune and their generated contents."""
    source = catalog[ids[0]]
    plural_bases = _plural_bases(source)
    plural_keys = {f"{base}.{category}" for base, categories in plural_bases.items() for category in categories}
    out: dict[str, str] = {}
    for locale_id in ids:
        directory = ANDROID_DIRS.get(locale_id)
        if directory is None:
            raise ValueError(f"no Android resource directory for locale {locale_id}")
        locale = catalog[locale_id]
        strings = {k: v for k, v in locale.items() if k not in plural_keys}
        plurals = {base: {category: locale[f"{base}.{category}"] for category in categories} for base, categories in plural_bases.items()}
        out[f"android/res/{directory}/strings.xml"] = _strings_xml(strings, plurals)
    out["android/src/Strings.kt"] = _strings_kt(source, plural_bases)
    return out


def generate(root: Path) -> dict[str, str]:
    rendered = render(*load_catalog(root / "i18n"))
    for rel, content in rendered.items():
        path = root / rel
        path.parent.mkdir(parents=True, exist_ok=True)
        if not path.is_file() or path.read_text(encoding="utf-8") != content:
            path.write_text(content, encoding="utf-8")
    return rendered


def main() -> int:
    root = Path(__file__).resolve().parent.parent
    try:
        rendered = generate(root)
    except (OSError, ValueError, KeyError, json.JSONDecodeError) as error:
        print(f"gen_strings: {error}", file=sys.stderr)
        return 1
    print(f"gen_strings: {len(rendered)} files from {root / 'i18n/android'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
