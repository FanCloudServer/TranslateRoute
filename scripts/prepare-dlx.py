#!/usr/bin/env python3
"""Build the pinned DLX wrapper for a Tauri target (requires Git and Go 1.27)."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
REVISION = "862881f03a499572c2683742590430cbcc2ac9a7"
TARGETS = {
    "x86_64-pc-windows-msvc": ("windows", "amd64", ".exe"),
    "x86_64-apple-darwin": ("darwin", "amd64", ""),
    "aarch64-apple-darwin": ("darwin", "arm64", ""),
    "x86_64-unknown-linux-gnu": ("linux", "amd64", ""),
    "aarch64-unknown-linux-gnu": ("linux", "arm64", ""),
}

def run(*args, cwd=None, env=None):
    subprocess.run(args, cwd=cwd, env=env, check=True)

def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--target", default="")
    args = parser.parse_args()
    target = args.target or subprocess.check_output(["rustc", "--print", "host-tuple"], text=True).strip()
    goos, goarch, ext = TARGETS[target]
    out = ROOT / "src-tauri" / "binaries" / ("translateroute-dlx-" + target + ext)
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="translateroute-dlx-") as tmp:
        src = Path(tmp)
        run("git", "init", "-q", cwd=src)
        run("git", "fetch", "--depth=1", "https://github.com/OwO-Network/DLX.git", REVISION, cwd=src)
        run("git", "checkout", "--detach", "FETCH_HEAD", cwd=src)
        assert subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=src, text=True).strip() == REVISION
        wrapper = src / "cmd" / "translateroute-dlx"
        wrapper.mkdir(parents=True)
        shutil.copyfile(ROOT / "sidecar" / "dlx" / "main.go", wrapper / "main.go")
        env = dict(os.environ, GOOS=goos, GOARCH=goarch, CGO_ENABLED="0")
        run("go", "build", "-mod=readonly", "-trimpath", "-o", str(out), "./cmd/translateroute-dlx", cwd=src, env=env)
    print("Prepared", out)

if __name__ == "__main__":
    main()
