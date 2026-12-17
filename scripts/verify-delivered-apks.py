# /// script
# requires-python = ">=3.12"
# ///
"""Verify bundletool's complete split APK set, not just the Gradle input JNI directory."""

from __future__ import annotations

import argparse
import hashlib
import struct
import subprocess
import tempfile
import zipfile
from pathlib import Path

PAGE_SIZE = 16384
MACHINES = {"arm64-v8a": 183, "x86_64": 62}
REQUIRED = {"libjnidispatch.so", "libfieldlog_core.so"}


def check_elf(data: bytes, abi: str) -> int:
    """Verify the ELF header and 16 KiB load-segment alignment for one native library."""
    if data[:6] != b"\x7fELF\x02\x01" or struct.unpack_from("<H", data, 18)[0] != MACHINES[abi]:
        message = f"Wrong ELF class, byte order or machine for {abi}"
        raise ValueError(message)
    offset = struct.unpack_from("<Q", data, 32)[0]
    stride, count = struct.unpack_from("<HH", data, 54)
    loads: list[int] = []
    for index in range(count):
        kind, _, file_offset, address, _, _, _, alignment = struct.unpack_from("<II6Q", data, offset + index * stride)
        if kind == 1:
            if alignment < PAGE_SIZE or alignment & (alignment - 1) or (file_offset - address) % alignment:
                message = f"Unaligned {abi} PT_LOAD at {file_offset:#x}: alignment {alignment:#x}"
                raise ValueError(message)
            loads.append(alignment)
    if not loads:
        message = "No loadable segments"
        raise ValueError(message)
    return min(loads)


def verify(archive: Path, zipalign: Path) -> None:
    """Verify ZIP alignment and native library ELF alignment across every APK in `archive`."""
    seen: set[str] = set()
    apk_count = 0
    with (
        zipfile.ZipFile(archive) as delivery,
        tempfile.TemporaryDirectory() as directory,
    ):
        local = Path(directory) / "delivered.apk"
        for entry in delivery.infolist():
            if not entry.filename.endswith(".apk"):
                continue
            apk_count += 1
            local.write_bytes(delivery.read(entry))
            # Invoke the caller-supplied zipalign binary directly without a shell.
            subprocess.run([zipalign, "-c", "-P", "16", "4", local], check=True)  # noqa: S603
            by_abi: dict[str, set[str]] = {}
            with zipfile.ZipFile(local) as apk:
                for library in apk.infolist():
                    if not library.filename.startswith("lib/") or not library.filename.endswith(".so"):
                        continue
                    _, abi, name = library.filename.split("/")
                    if abi not in MACHINES or library.compress_type != zipfile.ZIP_STORED:
                        message = f"Unexpected ABI or compressed native code: {library.filename}"
                        raise ValueError(message)
                    files = by_abi.setdefault(abi, set())
                    if name in files:
                        message = f"Duplicate {library.filename}"
                        raise ValueError(message)
                    files.add(name)
                    data = apk.read(library)
                    minimum = check_elf(data, abi)
                    print(
                        entry.filename,
                        library.filename,
                        hex(minimum),
                        hashlib.sha256(data).hexdigest(),
                    )
            for abi, files in by_abi.items():
                if not files >= REQUIRED:
                    message = f"Missing native dependency in {entry.filename}: {REQUIRED - files}"
                    raise ValueError(message)
                seen.add(abi)
    if seen != MACHINES.keys():
        message = f"Expected {sorted(MACHINES)}, found {sorted(seen)}"
        raise ValueError(message)
    print(f"Verified ZIP alignment of {apk_count} APKs and ELF alignment for {sorted(seen)}.")


def run_cli() -> None:
    """Parse the delivered archive and zipalign paths and verify the APKs."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path, help="Complete default-mode .apks from the release AAB")
    parser.add_argument("zipalign", type=Path, help="Android build-tools 35+ zipalign executable")
    args = parser.parse_args()
    verify(args.archive, args.zipalign)


if __name__ == "__main__":
    run_cli()
