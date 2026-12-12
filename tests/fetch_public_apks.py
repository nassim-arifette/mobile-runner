"""Fetch the optional third-party fixtures for examples/real-android-apps.json."""
import hashlib
import os
from pathlib import Path
import tempfile
import urllib.request


RELEASES = [
    ("FossifyOrg/Calculator", "1.4.0", "calculator-10-foss-release.apk",
     "7c5443c22d6d62c67dfe80df33ea9161ff0fa440f92590bcb45d7008b57613ed"),
    ("FossifyOrg/Notes", "1.7.0", "notes-13-foss-release.apk",
     "5a56e0e39cc488e1f3b947d3801006d3b7450ec73c67f03195c64c5fd3b6bced"),
    ("ankidroid/Anki-Android", "v2.25.3", "dev-AnkiDroid-2.25.3-play-universal.apk",
     "0f58e1b86075e22c116af1d673a44c620014e4ccc953a157eba49fb5b46a8c27"),
]


def verify(path, expected):
    digest = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            digest.update(chunk)
    if digest.hexdigest() != expected:
        raise ValueError(f"SHA-256 mismatch for {path}")


def fetch(directory):
    directory.mkdir(exist_ok=True, parents=True)
    for repo, tag, filename, digest in RELEASES:
        path = directory / filename
        if path.exists():
            verify(path, digest)
        else:
            url = f"https://github.com/{repo}/releases/download/{tag}/{filename}"
            print(f"Downloading {url}", flush=True)
            with tempfile.TemporaryDirectory(dir=directory) as work:
                temp = Path(work) / filename
                with urllib.request.urlopen(url, timeout=90) as response, temp.open("xb") as target:
                    while chunk := response.read(1024 * 1024):
                        if target.tell() + len(chunk) > 128 * 1024 * 1024:
                            raise ValueError("APK exceeds the expected size limit")
                        target.write(chunk)
                verify(temp, digest)
                os.replace(temp, path)
        print(f"Verified {filename}", flush=True)


if __name__ == "__main__":
    fetch(Path("artifacts/apks"))
