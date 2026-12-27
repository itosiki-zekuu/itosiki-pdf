"""Validate the current xtask outputs before publishing a Windows build."""
import hashlib
import json
import sys
import tomllib
import zipfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify(output, root=ROOT):
    # 古い結果を今回の成功と取り違えないようにする。
    manifest = output / "SHA256SUMS.txt"
    manifest.unlink(missing_ok=True)
    version = tomllib.loads((root / "Cargo.toml").read_text("utf-8"))["workspace"]["package"]["version"]
    prefix = f"ItosikiPDF-{version}"
    setup = output / f"{prefix}-setup.exe"
    portable = output / f"{prefix}-portable.zip"
    metadata = output / "latest.json"
    info = json.loads(metadata.read_text("utf-8"))
    if info["version"] != version or info["file"] != setup.name:
        raise ValueError("latest.json version or setup filename mismatch")
    if not setup.stat().st_size or info["sha256"] != sha256(setup):
        raise ValueError("empty setup or SHA-256 mismatch")
    notes = (root / "packaging/変わったこと.txt").read_text("utf-8").splitlines()
    if info["notes"] != [line for line in notes if line]:
        raise ValueError("release notes mismatch")

    # 未許可のファイル、重複、空ファイルを拒否。展開先への書き込みは行わない。
    expected = ["ItosikiPDF.exe", "itosiki.exe", "使い方.txt", "ライセンス.txt", "データ/このフォルダーについて.txt"]
    with zipfile.ZipFile(portable) as archive:
        if sorted(archive.namelist()) != sorted(f"{prefix}/{name}" for name in expected):
            raise ValueError("unexpected portable ZIP contents")
        for name in expected:
            member = f"{prefix}/{name}"
            if not archive.getinfo(member).file_size:
                raise ValueError(f"empty ZIP entry: {name}")
            with archive.open(member) as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            if name == "ライセンス.txt":
                continue  # ビルド時に依存部品から生成。本文は公開前に別途確認。
            if name.endswith(".exe"):
                target = Path() if sys.platform == "win32" else Path("x86_64-pc-windows-gnu")
                original = output / target / "release" / name
            else:
                original = root / "packaging" / ("データについて.txt" if "/" in name else name)
            if digest != sha256(original):
                raise ValueError(f"ZIP entry mismatch: {name}")

    files = [setup, portable, metadata]
    sums = "".join(f"{sha256(path)}  {path.name}\n" for path in files)
    manifest.write_text(sums, encoding="ascii", newline="\n")
    print(sums, end="")


if __name__ == "__main__":
    verify(Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target")
