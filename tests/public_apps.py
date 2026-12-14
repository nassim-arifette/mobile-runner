"""Run or check the four public app checkpoints on an English, light-theme Pixel AVD."""

import argparse
import json
from pathlib import Path, PureWindowsPath
import subprocess
import time

from PIL import Image

from fetch_public_apks import RELEASES, verify


SCENARIO = Path(__file__).resolve().parents[1] / "examples/real-android-apps.json"
CHECKS = [
    (17, {"12×7", "84"}, (172, 170, 173)),
    (17, {"SprintDemo", "Release 42 Mobile Runner"}, (254, 251, 255)),
    (17, {"MobileRunnerQA"}, (3, 169, 244)),
    (3, {"SprintDemo", "Release 42 Mobile Runner"}, (254, 251, 255)),
]


def require(ok, message):
    if not ok:
        raise ValueError(message)


def check_frame(path, size, color):
    # This is specific to the pinned apps and the portrait Pixel profile.
    # A switching activity can already expose its labels while the previous
    # window is still visible along the left edge.
    with Image.open(path, formats=["PNG"]) as image:
        require(image.size == size and image.mode in ("RGB", "RGBA"), f"{path.name} unexpected format")
        image.verify()
    with Image.open(path, formats=["PNG"]) as image:
        image.load()
        width, height = image.size
        if image.mode == "RGBA":
            require(image.getchannel("A").histogram()[255] >= width * height * 0.995,
                    f"{path.name} transparent frame")
        require(image.getcolors(16) is None, f"{path.name} nearly uniform frame")
        samples = [image.getpixel((0, y))[:3] for y in range(height * 4 // 100, height * 7 // 100)]
        matches = sum(all(abs(a - b) <= 12 for a, b in zip(pixel, color)) for pixel in samples)
        require(samples and matches >= len(samples) * 0.9, f"{path.name} unexpected toolbar or transition")


def check_run(out):
    rows = [json.loads(line) for line in (out / "test.jsonl").read_text(encoding="utf-8-sig").splitlines()]
    tools = ["start_android"] + ["run_matrix", "screenshot"] * len(CHECKS) + ["stop"]
    require([(r["step"], r["tool"]) for r in rows] == list(enumerate(tools, 1)), "Incomplete scenario")
    start = rows[0]["result"]
    require(start["owned"] and rows[-1]["result"]["ok"], "Missing emulator startup or shutdown")
    info = start["info"]
    width, height = map(int, info["screen"].split("×"))
    require(0 < width < height and width * height <= 12_000_000, "Expected a portrait Pixel display")
    for index, (count, expected, color) in enumerate(CHECKS):
        step = 3 + 2 * index
        matrix = rows[step - 2]["result"]
        row, = matrix["results"]
        require(matrix["ok"] and row["ok"] and row["completed"] == count, f"Failed batch {index + 1}")
        labels = {item.get("label") for item in row["snapshot"]["elements"]}
        require(expected <= labels, f"Missing UI checkpoint in batch {index + 1}")
        name = f"step-{step:03}.png"
        # Accept both path separators when moving a results directory between hosts.
        require(PureWindowsPath(rows[step - 1]["result"]["png"]).name == name, f"Missing {name} in timeline")
        check_frame(out / name, (width, height), color)
    count = sum(batch[0] for batch in CHECKS)
    print(f"{info['avd']} ({info['screen']}) passed {count} steps and four screenshot checks.")


def run(binary, avd, out):
    for _, _, name, digest in RELEASES:
        verify(Path("artifacts/apks") / name, digest)
    steps = json.loads(SCENARIO.read_text(encoding="utf-8"))
    require(steps[0]["name"] == "start_android" and steps[0]["arguments"]["read_only"] is True,
            "Expected a disposable Android device")
    steps[0]["arguments"]["avd"] = avd
    for step in steps:
        if step["name"] == "run_matrix":
            step["arguments"]["evidence"] = {"when": "failure"}
    out.mkdir(parents=True, exist_ok=False)
    scenario = out / "scenario.json"
    scenario.write_text(json.dumps(steps, indent=2), encoding="utf-8")
    started = time.monotonic()
    with (out / "test.jsonl").open("xb") as log:
        subprocess.run([binary.resolve(strict=True), "run", scenario, out], stdout=log, check=True)
    print(f"Runner elapsed {time.monotonic() - started:.2f} s")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--runner", type=Path, help="Run the scenario with this executable")
    mode.add_argument("--check", action="store_true", help="Check an existing run without starting a device")
    parser.add_argument("--avd", default="MobileRunner")
    parser.add_argument("--out", type=Path, required=True, help="A fresh directory for a new run")
    args = parser.parse_args()
    try:
        if args.runner:
            run(args.runner, args.avd, args.out)
        check_run(args.out)
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Public app test failed in {args.out}: {error}\n")
