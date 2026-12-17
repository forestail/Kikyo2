"""Build a portable release archive for the current host."""

import argparse
import platform
import plistlib
import re
from pathlib import Path
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory

ROOT = Path(__file__).resolve().parent.parent


def package_version():
    manifest = (ROOT / "crates/kikyo/Cargo.toml").read_text(encoding="utf-8")
    match = re.search(r'^version\s*=\s*"([^"]+)"', manifest, re.MULTILINE)
    if not match:
        raise ValueError("Expected package version in crates/kikyo/Cargo.toml")
    return match.group(1)


def mac_icon():
    """Wrap the supplied ICO's 256px PNG in an ICNS ic08 entry."""
    ico = (ROOT / "crates/kikyo/assets/kikyo2.ico").read_bytes()
    count = struct.unpack_from("<H", ico, 4)[0]
    for index in range(count):
        width, height, size, offset = struct.unpack_from("<BB6xII", ico, 6 + 16 * index)
        png = ico[offset:offset + size]
        if not width and not height and png.startswith(b"\x89PNG"):
            return struct.pack(">4sI4sI", b"icns", size + 16, b"ic08", size + 8) + png
    raise ValueError("Expected a 256px PNG in kikyo2.ico")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--installer", action="store_true", help="also build a Windows installer")
    parser.add_argument("--iscc", default="ISCC.exe", help="path to the Inno Setup compiler")
    args = parser.parse_args()
    system = platform.system()
    if system not in {"Windows", "Darwin"}:
        raise SystemExit("Build on Windows or macOS.")
    windows = system == "Windows"
    if args.installer and not windows:
        parser.error("--installer requires Windows")
    iscc = shutil.which(args.iscc) if args.installer else None
    if args.installer and not iscc:
        parser.error("Inno Setup 6 ISCC.exe was not found; pass its absolute path with --iscc")
    executable = "kikyo2.exe" if windows else "kikyo2"
    version = package_version()
    output = ROOT / "artifacts" / "distribution"
    output.mkdir(parents=True, exist_ok=True)

    with TemporaryDirectory(dir=output) as temporary:
        work = Path(temporary)
        target = ROOT / "target"
        subprocess.run(
            ["cargo", "build", "--locked", "--release", "-p", "kikyo2",
             "--target-dir", str(target)],
            cwd=ROOT,
            check=True,
        )
        stage = work / "Kikyo2"
        stage.mkdir()
        if windows:
            shutil.copy2(target / "release" / executable, stage / executable)
        else:
            contents = stage / "Kikyo2.app" / "Contents"
            binary_dir = contents / "MacOS"
            binary_dir.mkdir(parents=True)
            shutil.copy2(target / "release" / executable, binary_dir / executable)
            resources = contents / "Resources"
            resources.mkdir()
            (resources / "Kikyo2.icns").write_bytes(mac_icon())
            with (contents / "Info.plist").open("wb") as plist:
                plistlib.dump({
                    "CFBundleExecutable": executable,
                    "CFBundleIconFile": "Kikyo2.icns",
                    "CFBundleIdentifier": "app.kikyo2.input",
                    "CFBundleName": "Kikyo2",
                    "CFBundlePackageType": "APPL",
                    "CFBundleInfoDictionaryVersion": "6.0",
                    "CFBundleShortVersionString": version,
                    "CFBundleVersion": version,
                    "LSUIElement": True,
                }, plist)
        assets = (ROOT / "scripts/release-assets.txt").read_text(encoding="utf-8")
        for name in assets.splitlines():
            asset = Path(name)
            destination_dir = resources if not windows and asset.parts[0] == "layout" else stage
            destination = destination_dir / asset
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copy2(ROOT / asset, destination)
        shutil.copytree(ROOT / "doc", stage / "doc")
        name = f"Kikyo2-v{version}-{system.lower()}-{platform.machine().lower()}"
        archive = shutil.make_archive(str(work / name), "zip", work, stage.name)
        destination = output / f"{name}.zip"
        Path(archive).replace(destination)
        print(destination)
        if iscc:
            setup_name = name + "-setup"
            subprocess.run(
                [iscc, f"/DStage={stage}", f"/DSetupName={setup_name}",
                 f"/DSetupOutput={work}", str(ROOT / "scripts/kikyo2.iss")],
                cwd=ROOT,
                check=True,
            )
            installer = output / f"{setup_name}.exe"
            (work / installer.name).replace(installer)
            print(installer)


if __name__ == "__main__":
    main()
