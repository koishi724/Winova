#!/usr/bin/env python3
"""Build Winova release binaries, visual single-file installer, and source archive.

Usage (from repo root or any cwd):
  python packaging/build-release.py                 # package from already-built release binaries
  python packaging/build-release.py --build         # cargo build --release first
  python packaging/build-release.py --target-dir G:/CodeProject/AdvancedUI/target
  python packaging/build-release.py --nsis          # legacy NSIS installer instead of visual Setup

Outputs under dist/release-<version>/:
  Winova-<version>-x64-setup.exe
  Winova-<version>-source.zip
  SHA256SUMS.txt
"""
from __future__ import annotations

import argparse
import hashlib
import os
import pathlib
import re
import shutil
import subprocess
import sys
import zipfile

try:
    import tomllib
except ImportError:
    tomllib = None

ROOT = pathlib.Path(__file__).resolve().parents[1]
INSTALLER_DIR = ROOT / "packaging" / "installer"
TAURI_INSTALLER_DIR = ROOT / "apps" / "installer"
DEFAULT_TARGET = ROOT / "target"

BINARIES = [
    ("winova", "winova.exe"),
    ("winova-fileman", "winova-fileman.exe"),
    ("winova-index", "winova-index.exe"),
    ("winova-settings", "winova-settings.exe"),
    ("winova-shellhost", "winova_shellhost.dll"),
    ("winova-ai", "winova-ai.exe"),
    ("winova-drop", "winova-drop.exe"),
    ("winova-bt", "winova-bt.exe"),
    ("winova-content", "winova-content.exe"),
    ("winova-mcp", "winova-mcp.exe"),
]

TEST_CRATES = [
    "winova",
    "winova-fileman",
    "winova-installer",
    "muelle-shell",
    "muelle-core",
    "muelle-config",
    "muelle-ui",
    "muelle-index",
    "muelle-files-view",
    "muelle-canvas",
    "winova-content",
    "winova-mcp",
    "winova-drop",
    "winova-ext",
]


def workspace_version() -> str:
    cargo_toml = ROOT / "Cargo.toml"
    if tomllib is not None:
        with cargo_toml.open("rb") as fh:
            data = tomllib.load(fh)
        return data["workspace"]["package"]["version"]
    text = cargo_toml.read_text(encoding="utf-8")
    m = re.search(r'(?ms)^\[workspace\.package\].*?^version\s*=\s*"([^"]+)"', text)
    if not m:
        raise SystemExit("could not parse workspace.package.version from Cargo.toml")
    return m.group(1)


def find_makensis() -> pathlib.Path:
    local_appdata = os.environ.get("LOCALAPPDATA", "")
    candidates = [
        pathlib.Path(local_appdata) / "tauri" / "NSIS" / "Bin" / "makensis.exe",
        pathlib.Path(local_appdata) / "tauri" / "NSIS" / "makensis.exe",
        pathlib.Path(r"C:\Program Files (x86)\NSIS\makensis.exe"),
        pathlib.Path(r"C:\Program Files\NSIS\makensis.exe"),
    ]
    for candidate in candidates:
        if candidate.is_file():
            return candidate
    raise SystemExit("makensis.exe not found (expected Tauri NSIS cache under %LOCALAPPDATA%\\tauri\\NSIS)")


def cargo(*args: str, target_dir: pathlib.Path | None = None, extra_env: dict[str, str] | None = None) -> None:
    env = os.environ.copy()
    if target_dir is not None:
        env["CARGO_TARGET_DIR"] = str(target_dir)
    if extra_env:
        env.update(extra_env)
    cmd = ["cargo", *args]
    print(f"[cargo] {' '.join(args)}", flush=True)
    proc = subprocess.run(cmd, cwd=ROOT, env=env)
    if proc.returncode != 0:
        raise SystemExit(f"cargo failed with exit code {proc.returncode}")


def sha256(path: pathlib.Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def stage_files(target_dir: pathlib.Path, stage_dir: pathlib.Path) -> None:
    if stage_dir.exists():
        shutil.rmtree(stage_dir)
    stage_dir.mkdir(parents=True)
    for _, filename in BINARIES:
        src = target_dir / "release" / filename
        if not src.is_file():
            raise SystemExit(f"missing release artifact: {src} (run with --build)")
        shutil.copy2(src, stage_dir / filename)
        print(f"  staged {filename:26s} {src.stat().st_size / 1024 / 1024:.2f} MB")

    vcruntime = pathlib.Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32" / "VCRUNTIME140.dll"
    if not vcruntime.is_file():
        raise SystemExit(f"64-bit VCRUNTIME140.dll not found at {vcruntime}")
    shutil.copy2(vcruntime, stage_dir / "VCRUNTIME140.dll")

    shutil.copy2(ROOT / "LICENSE", stage_dir / "LICENSE")
    shutil.copy2(INSTALLER_DIR / "restore-shell.cmd", stage_dir / "restore-shell.cmd")
    shutil.copy2(INSTALLER_DIR / "README-TESTING.txt", stage_dir / "使用说明.txt")


def pack_payload_zip(stage_dir: pathlib.Path, payload_zip: pathlib.Path) -> None:
    payload_zip.parent.mkdir(parents=True, exist_ok=True)
    if payload_zip.exists():
        payload_zip.unlink()
    count = 0
    with zipfile.ZipFile(payload_zip, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for item in sorted(stage_dir.rglob("*")):
            if item.is_file():
                rel = item.relative_to(stage_dir).as_posix()
                zf.write(item, arcname=rel)
                count += 1
    print(f"  payload zip: {payload_zip.name} ({count} files, {payload_zip.stat().st_size / 1024 / 1024:.2f} MB)")


def build_source_zip(version: str, out_path: pathlib.Path) -> None:
    raw = subprocess.check_output(
        ["git", "ls-files", "-co", "--exclude-standard", "-z"], cwd=ROOT
    )
    names = [n for n in raw.decode("utf-8").split("\x00") if n]
    skip_ext = {".png", ".jpg", ".jpeg", ".webp", ".mp4", ".zip", ".7z", ".exe", ".dll"}
    private_names = {".env", "id_rsa", "id_ed25519"}
    written = 0
    with zipfile.ZipFile(out_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as zf:
        for rel in sorted(set(names)):
            p = ROOT / rel
            if not p.is_file():
                continue
            ext = p.suffix.lower()
            if ext in skip_ext or rel.startswith("legacy/") or rel.startswith("target"):
                continue
            if p.name.lower() in private_names or ext in {".pem", ".key"}:
                continue
            data = p.read_bytes()
            if re.search(rb"-----BEGIN [A-Z ]*PRIVATE KEY-----\s*[A-Za-z0-9+/=\r\n]{64,}-----END", data):
                raise SystemExit(f"refusing to include private key material in source zip: {rel}")
            arc = f"Winova-{version}/{rel.replace(os.sep, '/')}"
            zf.writestr(arc, data)
            written += 1
    print(f"  source zip: {out_path.name} ({written} files, {out_path.stat().st_size / 1024 / 1024:.2f} MB)")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build", action="store_true", help="compile release binaries first")
    parser.add_argument("--test", action="store_true", help="run unit tests before packaging")
    parser.add_argument("--nsis", action="store_true", help="build legacy NSIS installer instead of visual Setup")
    parser.add_argument("--with-source", action="store_true", help="also build Winova-<ver>-source.zip snapshot")
    parser.add_argument("--target-dir", type=pathlib.Path, default=DEFAULT_TARGET)
    args = parser.parse_args()

    version = workspace_version()
    out_dir = ROOT / "dist" / f"release-{version}"
    out_dir.mkdir(parents=True, exist_ok=True)
    stage_dir = out_dir / "stage"

    if args.test:
        cargo("test", "--release", *(sum((["-p", c] for c in TEST_CRATES), [])), target_dir=args.target_dir)
    if args.build:
        cargo(
            "build",
            "--release",
            *(sum((["-p", pkg] for pkg, _ in BINARIES), [])),
            target_dir=args.target_dir,
        )

    stage_files(args.target_dir, stage_dir)

    setup_exe = out_dir / f"Winova-{version}-x64-setup.exe"
    if setup_exe.exists():
        setup_exe.unlink()

    if args.nsis:
        nsi_src = INSTALLER_DIR / "winova-setup.nsi"
        nsi_bom = out_dir / "winova-setup.nsi"
        text = nsi_src.read_text(encoding="utf-8-sig")
        nsi_bom.write_text(text, encoding="utf-8-sig")

        makensis = find_makensis()
        cmd = [
            str(makensis),
            f"/DVERSION={version}",
            f"/DSTAGE={stage_dir}",
            f"/DOUTFILE={setup_exe}",
            str(nsi_bom),
        ]
        print(f"[makensis] {makensis}", flush=True)
        subprocess.run(cmd, cwd=ROOT, check=True)
    else:
        payload_zip = TAURI_INSTALLER_DIR / "payload" / "payload.zip"
        pack_payload_zip(stage_dir, payload_zip)
        cargo(
            "build",
            "--release",
            "-p",
            "winova-installer",
            target_dir=args.target_dir,
            extra_env={"WINOVA_INSTALLER_EMBED_UAC": "1"},
        )
        built_installer = args.target_dir / "release" / "winova-installer.exe"
        if not built_installer.is_file():
            raise SystemExit(f"missing built installer: {built_installer}")
        shutil.copy2(built_installer, setup_exe)
        # Clean payload.zip after embedding so git tree stays lightweight.
        payload_zip.unlink(missing_ok=True)

    artifacts = [setup_exe]
    if args.with_source:
        source_zip = out_dir / f"Winova-{version}-source.zip"
        build_source_zip(version, source_zip)
        artifacts.append(source_zip)

    sums = []
    for artifact in artifacts:
        sums.append(f"{sha256(artifact)}  {artifact.name}")
    (out_dir / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="ascii")

    print("\nArtifacts:")
    for line in sums:
        name = line.split("  ", 1)[1]
        size_mb = (out_dir / name).stat().st_size / 1024 / 1024
        print(f"  {out_dir / name}  ({size_mb:.2f} MB)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
