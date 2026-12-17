# /// script
# requires-python = ">=3.11"
# dependencies = []
# ///
"""Validate first-party native catalogs and exercise malformed translations without changing source files."""

from __future__ import annotations

import argparse
import json
import plistlib
import re
import tempfile
import xml.etree.ElementTree as ET
from collections import Counter
from pathlib import Path
from typing import TYPE_CHECKING, Any

if TYPE_CHECKING:
    from collections.abc import Callable, Iterable

ROOT = Path(__file__).resolve().parents[1]
IOS = ROOT / "ios/Fieldlog"
RES = ROOT / "android/app/src/main/res"
WEB_SITE = ROOT / "web/site"
QUANTITIES = {"one", "other"}
FORMAT = re.compile(r"%%|%(?:(\d+)\$)?(lld|llu|@|s|d)")
IOS_PLURALS = {
    "%lld save pending",
    "%lld note added to your account",
    "%lld change is waiting to sync when you sign in to this account again.",
}
ANDROID_PLURALS = {
    "offline_pending_count",
    "account_sign_out_pending",
    "moved_notes",
    "edit_photos_will_remove",
    "photos_attached",
    "photo_total",
    "photo_count",
    "photo_limit_hint",
    "tag_count",
    "draft_too_many_tags",
    "draft_invalid_tag",
}
WEB_SITE_PAGES = ("index.html", "privacy/index.html", "terms/index.html", "support/index.html")


def _xml_from_string(markup: str) -> ET.Element:
    """Parse hardcoded localization test XML without third-party dependencies."""
    return ET.fromstring(markup)  # noqa: S314


def _xml_from_file(path: Path) -> ET.Element:
    """Parse a first-party Android resource file from this repository."""
    return ET.parse(path).getroot()  # noqa: S314


def require(condition: object, message: str) -> None:
    """Raise a validation error when a localization invariant does not hold."""
    if not condition:
        raise ValueError(message)


def signature(text: str | None) -> Counter[tuple[int, str]]:
    """Return the positional format-placeholder signature of a translated string."""
    require(isinstance(text, str) and text.strip(), "empty translation")
    assert isinstance(text, str)  # noqa: S101
    require("%" not in FORMAT.sub("", text), f"unknown format: {text}")
    arguments: Counter[tuple[int, str]] = Counter()
    index = 0
    for match in FORMAT.finditer(text):
        position, kind = match.groups()
        if kind:
            index += 1
            arguments[(int(position or index), kind)] += 1
    return arguments


def compare(key: str, source: str | None, target: str | None) -> None:
    """Verify that source and translated strings require identical placeholders."""
    require(signature(source) == signature(target), f"{key}: placeholder mismatch")


def quantities(key: str, forms: Iterable[str]) -> None:
    """Verify that a plural resource provides exactly the required quantity forms."""
    require(set(forms) == QUANTITIES, f"{key}: expected one and other")


def resources(root: ET.Element) -> dict[str, ET.Element]:
    """Index unique Android resource elements by their `name` attribute."""
    result: dict[str, ET.Element] = {}
    for item in root:
        key = item.attrib["name"]
        require(key not in result, f"duplicate resource: {key}")
        result[key] = item
    return result


def android(defaults: ET.Element, finnish: ET.Element, plurals: set[str]) -> None:
    """Validate Android default and Finnish string and plural resources."""
    en, fi = resources(defaults), resources(finnish)
    expected = {k for k, v in en.items() if v.get("translatable") != "false"}
    require(expected == fi.keys(), f"Android key mismatch: {expected ^ fi.keys()}")
    require(
        {k for k in expected if en[k].tag == "plurals"} == plurals,
        "missing Android plural resource",
    )
    for key, translated in fi.items():
        source = en[key]
        require(source.tag == translated.tag, f"{key}: resource type mismatch")
        if source.tag == "plurals":
            reference = {item.attrib["quantity"]: item.text for item in source}
            forms = {item.attrib["quantity"]: item.text for item in translated}
            quantities(key, reference)
            quantities(key, forms)
            for name, text in forms.items():
                compare(key, reference[name], text)
        else:
            compare(key, source.text, translated.text)


def catalog(data: dict[str, Any], *, permissions: bool = False, counts: bool = True) -> None:
    """
    Validate an Apple `.xcstrings` catalog for English and Finnish completeness.

    `counts` requires the app's count-dependent keys, which only the main UI catalog holds.
    """
    require(data["sourceLanguage"] == "en", "missing English fallback")
    entries = data["strings"]
    if counts and not permissions:
        require(entries.keys() >= IOS_PLURALS, "missing iOS count key")
    for key, record in entries.items():
        if permissions and key in {"CFBundleName", "CFBundleDisplayName"}:
            continue
        languages = record.get("localizations", {})
        require("fi" in languages, f"{key}: missing Finnish")
        if key in IOS_PLURALS:
            for language in ("en", "fi"):
                forms = languages.get(language, {}).get("variations", {}).get("plural", {})
                quantities(key, forms)
                for value in forms.values():
                    compare(key, key, value["stringUnit"]["value"])
        else:
            english = languages.get("en", {}).get("stringUnit", {}).get("value", None if permissions else key)
            unit = languages["fi"].get("stringUnit", {})
            require(unit.get("state") == "translated", f"{key}: unfinished translation")
            compare(key, english, unit.get("value"))


def web_site(site_root: Path) -> None:
    """Validate that static English and Finnish site pages stay in parity."""
    for rel in WEB_SITE_PAGES:
        en_path = site_root / rel
        fi_path = site_root / "fi" / rel
        require(en_path.is_file(), f"missing English web page: {rel}")
        require(fi_path.is_file(), f"missing Finnish web page: fi/{rel}")
        en_html = en_path.read_text(encoding="utf-8")
        fi_html = fi_path.read_text(encoding="utf-8")
        require('<html lang="en">' in en_html, f"{rel}: missing lang=en")
        require('<html lang="fi">' in fi_html, f"fi/{rel}: missing lang=fi")
        require('hreflang="fi"' in en_html, f"{rel}: missing Finnish alternate link")
        require('hreflang="en"' in fi_html, f"fi/{rel}: missing English alternate link")
        require(en_html != fi_html, f"fi/{rel}: untranslated Finnish page")


def negative_fixtures() -> None:
    """Require each malformed fixture to fail for its intended reason."""
    default = _xml_from_string('<resources><string name="a">%1$s %2$d</string></resources>')
    for label, candidate in [
        ("Android key mismatch", "<resources/>"),
        (
            "placeholder mismatch",
            '<resources><string name="a">%2$s %1$d</string></resources>',
        ),
        ("empty translation", '<resources><string name="a"/></resources>'),
    ]:
        reject(label, android, default, _xml_from_string(candidate), set())
    counts = _xml_from_string(
        '<resources><plurals name="count">'
        '<item quantity="one">%d note</item>'
        '<item quantity="other">%d notes</item>'
        "</plurals></resources>"
    )
    missing_form = _xml_from_string(
        '<resources><plurals name="count"><item quantity="other">%d merkintää</item></plurals></resources>'
    )
    reject("expected one and other", android, counts, missing_form, {"count"})
    reject("missing English fallback", catalog, {"sourceLanguage": "fi"})
    reject(
        "missing Finnish",
        catalog,
        {"sourceLanguage": "en", "strings": {"NSCameraUsageDescription": {}}},
        permissions=True,
    )
    compare("valid reorder", "%1$s %2$d", "%2$d %1$s")
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        for rel in WEB_SITE_PAGES:
            en_file = root / rel
            en_file.parent.mkdir(parents=True, exist_ok=True)
            en_file.write_text(
                '<html lang="en"><link rel="alternate" hreflang="fi">',
                encoding="utf-8",
            )
        reject("missing Finnish web page", web_site, root)
        for rel in WEB_SITE_PAGES:
            fi_file = root / "fi" / rel
            fi_file.parent.mkdir(parents=True, exist_ok=True)
            fi_file.write_text('<html lang="fi"><link rel="alternate" hreflang="en">', encoding="utf-8")
        web_site(root)


def reject(reason: str, check: Callable[..., object], *args: object, **kwargs: object) -> None:
    """Assert that invoking a validation check raises a `ValueError` containing `reason`."""
    try:
        check(*args, **kwargs)
    except ValueError as error:
        require(reason in str(error), f"wrong failure for {reason}: {error}")
    else:
        message = f"broken fixture passed: {reason}"
        raise ValueError(message)


def check_native_catalogs() -> dict[str, Any]:
    """Check native catalogs and return the iOS UI catalog for compiler validation."""
    negative_fixtures()
    android(
        _xml_from_file(RES / "values/strings.xml"),
        _xml_from_file(RES / "values-fi/strings.xml"),
        ANDROID_PLURALS,
    )
    require(
        (RES / "resources.properties").read_text(encoding="utf-8").strip() == "unqualifiedResLocale=en",
        "wrong Android fallback",
    )
    require(
        plistlib.loads((IOS / "Info.plist").read_bytes())["CFBundleLocalizations"] == ["en", "fi"],
        "wrong iOS locales",
    )
    ui = json.loads((IOS / "Localizable.xcstrings").read_text(encoding="utf-8"))
    catalog(ui)
    # Siri and Spotlight phrases, and the widget extension's own strings.
    for path in (IOS / "AppShortcuts.xcstrings", IOS.parent / "FieldlogWidgets/Localizable.xcstrings"):
        catalog(json.loads(path.read_text(encoding="utf-8")), counts=False)
    require(
        plistlib.loads((IOS.parent / "FieldlogWidgets/Info.plist").read_bytes())["CFBundleLocalizations"]
        == ["en", "fi"],
        "wrong widget locales",
    )
    return ui


def parse_args() -> argparse.Namespace:
    """Parse the optional compiler-output directory."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--stringsdata",
        type=Path,
        help="Validate Swift compiler output from the app target's Objects-normal/arm64 directory.",
    )
    return parser.parse_args()


def check_compiler_strings(ui: dict[str, Any], directory: Path | None) -> None:
    """Compare compiler-extracted strings with the iOS UI catalog when supplied."""
    if directory:
        extracted = {
            entry["key"]
            for path in directory.glob("*.stringsdata")
            for entry in json.loads(path.read_text(encoding="utf-8")).get("tables", {}).get("Localizable", [])
        }
        require(extracted, "no compiler-extracted strings")
        require(
            extracted <= ui["strings"].keys(),
            f"missing extracted keys: {extracted - ui['strings'].keys()}",
        )


def check_permissions_and_web() -> None:
    """Check permission strings and the localized web site."""
    info = json.loads((IOS / "InfoPlist.xcstrings").read_text(encoding="utf-8"))
    require(
        {
            "NSCameraUsageDescription",
            "NSLocationWhenInUseUsageDescription",
            "NSLocalNetworkUsageDescription",
        }
        <= info["strings"].keys(),
        "missing permission copy",
    )
    catalog(info, permissions=True)
    web_site(WEB_SITE)
    print(
        "English and Finnish native and web resources, format arguments, "
        "plural forms, fallback and negative fixtures passed."
    )


if __name__ == "__main__":
    ui = check_native_catalogs()
    check_compiler_strings(ui, parse_args().stringsdata)
    check_permissions_and_web()
