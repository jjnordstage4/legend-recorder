#!/usr/bin/env python3
"""Legend doctor: check the build toolchain, source languages, and app bundle.

This is a developer helper written in Python (standard library only). It does
not change any file. Run it from the repository root:

    python3 scripts/doctor.py

The report shows:
  * host OS, architecture, CPU count, and memory;
  * the compilers that the build needs (Rust, C, Swift, shell, Python);
  * the languages used in the app source, by file count and line count;
  * the release app bundle (version, size, architectures, signature) when
    dist/Legend.app exists.
"""

from __future__ import annotations

import os
import platform
import shutil
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent

LANGUAGES = [
    ("Rust", {".rs"}),
    ("Slint", {".slint"}),
    ("Objective-C", {".m", ".h"}),
    ("Swift", {".swift"}),
    ("C", {".c"}),
    ("Python", {".py"}),
    ("Shell", {".sh"}),
]

# Directories that hold app source. Build output and third-party code are not
# part of the count.
SOURCE_DIRS = ["apps", "crates", "scripts", "packaging"]

SKIP_DIRS = {"target", "dist", "node_modules", ".git", "test-output"}


def run(command: list[str]) -> str | None:
    """Run a command and return its first output line, or None on failure."""
    env = dict(os.environ)
    cargo_bin = str(Path.home() / ".cargo" / "bin")
    if cargo_bin not in env.get("PATH", "").split(os.pathsep):
        env["PATH"] = cargo_bin + os.pathsep + env.get("PATH", "")
    try:
        result = subprocess.run(
            command,
            capture_output=True,
            text=True,
            timeout=20,
            check=False,
            env=env,
        )
    except (OSError, subprocess.SubprocessError):
        return None
    if result.returncode != 0:
        return None
    text = (result.stdout or result.stderr).strip()
    return text.splitlines()[0] if text else ""


def human_bytes(size: int) -> str:
    value = float(size)
    for unit in ("B", "KB", "MB", "GB"):
        if value < 1024.0 or unit == "GB":
            return f"{value:.1f} {unit}" if unit != "B" else f"{int(value)} B"
        value /= 1024.0
    return f"{value:.1f} GB"


def host_summary() -> list[str]:
    lines = [
        f"Host: {platform.system()} {platform.release()} ({platform.machine()})",
        f"Python: {platform.python_version()}",
    ]
    cpu = os.cpu_count() or 0
    try:
        mem = os.sysconf("SC_PAGE_SIZE") * os.sysconf("SC_PHYS_PAGES")
        lines.append(f"CPU threads: {cpu} · physical memory: {human_bytes(mem)}")
    except (ValueError, OSError, AttributeError):
        lines.append(f"CPU threads: {cpu}")
    return lines


def toolchain_summary() -> list[str]:
    tools = [
        ("cargo", ["cargo", "--version"]),
        ("rustc", ["rustc", "--version"]),
        ("clang", ["clang", "--version"]),
        ("swiftc", ["xcrun", "--find", "swiftc"]),
        ("python3", ["python3", "--version"]),
    ]
    lines = []
    missing = []
    for name, command in tools:
        output = run(command)
        if output is None:
            missing.append(name)
            lines.append(f"  {name:8} MISSING")
        else:
            lines.append(f"  {name:8} {output}")
    if missing:
        lines.append(f"  Missing tools: {', '.join(missing)} (run inside a login shell with ~/.cargo/bin on PATH)")
    return lines


def language_summary() -> list[str]:
    counts = {name: [0, 0] for name, _ in LANGUAGES}
    for directory in SOURCE_DIRS:
        base = ROOT / directory
        if not base.is_dir():
            continue
        for path in base.rglob("*"):
            if not path.is_file():
                continue
            if any(part in SKIP_DIRS for part in path.parts):
                continue
            suffix = path.suffix.lower()
            for name, suffixes in LANGUAGES:
                if suffix in suffixes:
                    try:
                        with path.open("r", encoding="utf-8", errors="ignore") as handle:
                            line_count = sum(1 for _ in handle)
                    except OSError:
                        line_count = 0
                    counts[name][0] += 1
                    counts[name][1] += line_count
                    break
    lines = []
    for name, (files, lines_count) in counts.items():
        marker = "yes" if files else "no "
        lines.append(f"  {marker} {name:11} {files:3} files · {lines_count:6} lines")
    return lines


def bundle_summary() -> list[str]:
    app = ROOT / "dist" / "Legend.app"
    if not app.is_dir():
        return ["dist/Legend.app is not built yet. Run scripts/build-app.sh release."]
    lines = []
    plist = app / "Contents" / "Info.plist"
    version = run(
        ["/usr/libexec/PlistBuddy", "-c", "Print :CFBundleShortVersionString", str(plist)]
    )
    lines.append(f"Bundle: {app.relative_to(ROOT)} · version {version or 'unknown'}")
    total = 0
    for path in app.rglob("*"):
        if path.is_file():
            total += path.stat().st_size
    lines.append(f"Size on disk: {human_bytes(total)}")
    binary = app / "Contents" / "MacOS" / "legend-desktop"
    if binary.is_file():
        arch = run(["/usr/bin/lipo", "-archs", str(binary)])
        lines.append(f"Binary: {human_bytes(binary.stat().st_size)} · arch {arch or 'unknown'}")
    result = subprocess.run(
        ["/usr/bin/codesign", "--verify", "--deep", "--strict", str(app)],
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode == 0:
        lines.append("Signature: valid (ad-hoc or Developer ID)")
    else:
        detail = (result.stderr or result.stdout).strip().splitlines()
        lines.append("Signature: INVALID" + (f" ({detail[0]})" if detail else ""))
    return lines


def main() -> int:
    print("Legend doctor")
    print("=============")
    print()
    print("Host and toolchain")
    for line in host_summary():
        print(f"  {line}")
    print()
    for line in toolchain_summary():
        print(line)
    print()
    print("Languages in app source")
    for line in language_summary():
        print(line)
    print()
    print("Release bundle")
    for line in bundle_summary():
        print(f"  {line}")
    print()
    print("Performance checklist")
    print("  - Guard tab: Frame Guard on, CPU/GPU/RAM/Temp readout every 2 s idle / 500 ms recording")
    print("  - Live FPS and bitrate yield first; capture FPS steps down only under load")
    print("  - Idle controller skips native status polling and Slint repaints; GPU probe cached for 1 s")
    print("  - Compact window: 264×352 (264×380 with title bar); no floating HUD (the main window is the only Legend window)")
    print("  - UI: Legend Deck — adaptive light/dark, dark icon dock with 8 tabs (Capture, Audio, Video, Stream, Output, Guard, Tools, System); session modes Record / Stream / Both; start delay; recording keyframe interval; screenshots and diagnostics on Tools")
    print("  - Video: H.264 on GPU, HEVC on CPU; ProRes 422 LT / 422 / 422 HQ / 4444 to QuickTime .mov; AAC bitrate buttons 96/128/192/256 kbps (range 64–320)")
    print("  - Release profile: opt-level 3, codegen-units 1, thin LTO, stripped, panic=abort")
    print("  - Slint features: winit backend, femtovg renderer, accessibility, std/compat only")
    return 0


if __name__ == "__main__":
    sys.exit(main())
