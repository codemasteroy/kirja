#!/usr/bin/env python3
"""Verify an Android release .aab keeps ML Kit's reflective registrars and asks for no network permissions."""

import re
import struct
import sys
import zipfile

FORBIDDEN_PERMISSIONS = (
    "android.permission.INTERNET",
    "android.permission.ACCESS_NETWORK_STATE",
    "android.permission.ACCESS_LOCAL_NETWORK",
)

EXPECTED_REGISTRARS = (
    "com.google.mlkit.common.internal.CommonComponentRegistrar",
    "com.google.mlkit.vision.common.internal.VisionCommonRegistrar",
    "com.google.mlkit.vision.text.internal.TextRegistrar",
)


def read_uleb128(buf: bytes, pos: int) -> tuple[int, int]:
    result = 0
    shift = 0
    while True:
        byte = buf[pos]
        pos += 1
        result |= (byte & 0x7F) << shift
        if not (byte & 0x80):
            return result, pos
        shift += 7


def dex_class_methods(dex: bytes) -> dict[str, tuple[set[str], set[str]]]:
    if not dex.startswith(b"dex\n"):
        raise ValueError("Invalid DEX header")
    str_ids_size, str_ids_off = struct.unpack_from("<II", dex, 56)
    type_ids_size, type_ids_off = struct.unpack_from("<II", dex, 64)
    method_ids_size, method_ids_off = struct.unpack_from("<II", dex, 88)
    class_defs_size, class_defs_off = struct.unpack_from("<II", dex, 96)

    strings: list[str] = []
    for i in range(str_ids_size):
        off = struct.unpack_from("<I", dex, str_ids_off + i * 4)[0]
        _, pos = read_uleb128(dex, off)
        end = dex.index(0, pos)
        strings.append(dex[pos:end].decode("utf-8", "replace"))

    types = [
        strings[struct.unpack_from("<I", dex, type_ids_off + i * 4)[0]]
        for i in range(type_ids_size)
    ]
    method_names = [
        strings[struct.unpack_from("<HHI", dex, method_ids_off + i * 8)[2]]
        for i in range(method_ids_size)
    ]

    result: dict[str, tuple[set[str], set[str]]] = {}
    for i in range(class_defs_size):
        cls_idx, _, _, _, _, _, data_off, _ = struct.unpack_from(
            "<IIIIIIII", dex, class_defs_off + i * 32
        )
        cls_name = types[cls_idx]
        direct: set[str] = set()
        virtual: set[str] = set()
        if data_off != 0:
            pos = data_off
            static_fields, pos = read_uleb128(dex, pos)
            instance_fields, pos = read_uleb128(dex, pos)
            direct_methods, pos = read_uleb128(dex, pos)
            virtual_methods, pos = read_uleb128(dex, pos)
            for _ in range(static_fields + instance_fields):
                _, pos = read_uleb128(dex, pos)
                _, pos = read_uleb128(dex, pos)
            for count, target in ((direct_methods, direct), (virtual_methods, virtual)):
                mid = 0
                for _ in range(count):
                    diff, pos = read_uleb128(dex, pos)
                    _, pos = read_uleb128(dex, pos)
                    _, pos = read_uleb128(dex, pos)
                    mid += diff
                    target.add(method_names[mid])
        result[cls_name] = (direct, virtual)
    return result


def main() -> int:
    if len(sys.argv) != 2:
        print(f"Usage: {sys.argv[0]} <path-to-release.aab>", file=sys.stderr)
        return 2

    bundle_path = sys.argv[1]
    errors: list[str] = []

    with zipfile.ZipFile(bundle_path) as zf:
        manifest = zf.read("base/manifest/AndroidManifest.xml")

        if b"work.kirjanpito.kuitti" not in manifest:
            errors.append("Manifest does not mention work.kirjanpito.kuitti.")

        for perm in FORBIDDEN_PERMISSIONS:
            if perm.encode("ascii") in manifest:
                errors.append(f"App bundle asks for forbidden permission: {perm}")

        # Collect every ComponentRegistrar declared in the merged manifest plus expected ML Kit ones.
        manifest_registrars = {
            m.decode("ascii")
            for m in re.findall(
                rb"com\.google\.firebase\.components:([A-Za-z0-9_.$]+)", manifest
            )
        }
        for reg in EXPECTED_REGISTRARS:
            if reg not in manifest_registrars:
                errors.append(f"Manifest is missing expected registrar: {reg}")
        registrars = sorted(manifest_registrars | set(EXPECTED_REGISTRARS))

        dex_entries = [
            name
            for name in zf.namelist()
            if name.startswith("base/dex/classes") and name.endswith(".dex")
        ]
        if not dex_entries:
            errors.append("App bundle contains no base/dex/classes*.dex files.")

        all_classes: dict[str, tuple[set[str], set[str]]] = {}
        for entry in dex_entries:
            all_classes.update(dex_class_methods(zf.read(entry)))

        for reg in registrars:
            desc = "L" + reg.replace(".", "/") + ";"
            if desc not in all_classes:
                errors.append(f"Registrar class missing from DEX: {reg}")
                continue
            direct, virtual = all_classes[desc]
            if "<init>" not in direct:
                errors.append(
                    f"Registrar class {reg} is missing <init>() in DEX (stripped by R8)"
                )
            if "getComponents" not in virtual:
                errors.append(
                    f"Registrar class {reg} is missing getComponents() in DEX (stripped/renamed by R8)"
                )

    if errors:
        for err in errors:
            print(f"::error::{err}", file=sys.stderr)
        return 1

    print(
        f"Verified {bundle_path}: zero network permissions and all {len(registrars)} ML Kit registrars keep <init>() and getComponents()."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
