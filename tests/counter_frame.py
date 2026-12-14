"""Read the two repository counter fixtures from native PNGs, without OCR.

This is a narrow fallback when accessibility is unavailable. The background
separates zero from positive counts, but every positive value has the same
color. Check the lettering and the digit before accepting a frame.
"""
from io import BytesIO

from PIL import Image


class _Glyph:
    def __init__(self, x, columns):
        self.x = x
        self.columns = columns
        self.width = len(columns)
        self.top = min(c[0] for c in columns)
        self.bottom = max(c[-1] for c in columns)
        self.height = self.bottom - self.top + 1

    def strokes(self):
        # Where does a horizontal and vertical cross through the glyph hit ink?
        mid_y = (self.top + self.bottom) // 2
        mid_x = self.width // 2
        quarter = self.width // 4
        center = self.columns[mid_x]
        return "".join(tag for tag, hit in (
            ("L", any(mid_y in c for c in self.columns[:quarter])),
            ("R", any(mid_y in c for c in self.columns[-quarter:])),
            ("T", center[0] <= self.top + self.height // 4),
            ("B", center[-1] >= self.bottom - self.height // 4),
            ("M", mid_y in center),
        ) if hit)

    def crossbar(self):
        return any(sum(y in c for c in self.columns) >= self.width * 0.75
                   for y in range(self.top, self.top + self.height * 2 // 5))

    def is_zero(self):
        # The counter's zero encloses a hole through its middle.
        return (0.55 <= self.width / self.height <= 0.88 and self.strokes() == "LRTB"
                and not any(self.top + self.height * 0.36 <= y <= self.top + self.height * 0.64
                            for column in self.columns[self.width * 2 // 5:self.width * 3 // 5]
                            for y in column))

    def is_one(self):
        if not 0.27 <= self.width / self.height <= 0.54:
            return False
        # A long right stem and a short flag on the upper left.
        half = self.width // 2
        return (max(map(len, self.columns[half:])) >= self.height * 0.90
                and self.columns[0][-1] < self.top + self.height * 0.45
                and all(c[-1] < self.top + self.height * 0.5 for c in self.columns[:self.width // 4]))


def _read(image, platform):
    w, h = image.size
    pixels = image.load()
    # The RGB constants come from tests/counter-ios/main.m and the Android
    # counter activity. Sample away from system bars and the title.
    samples = [pixels[x * w // 10, y * h // 10] for x in range(1, 10) for y in (2, 3, 4, 6, 7, 8)]

    def matches(green):
        return all(abs(p[0] - 25) <= 16 and abs(p[1] - green) <= 14 and abs(p[2] - 110) <= 16
                   and (len(p) == 3 or p[3] == 255) for p in samples)

    if matches(50):
        expected = 0
    elif matches(125):
        expected = 1
    else:
        return None

    # Split the centered white title at entirely blank columns.
    glyphs = []
    columns = []
    rows = range(42 * h // 100, 58 * h // 100)
    for x in range(w // 10, 9 * w // 10):
        ink = [y for y in rows if pixels[x, y][0] >= 220 and min(pixels[x, y]) >= 220]
        if ink:
            if ink[-1] - ink[0] > h * 0.07:
                return None
            columns.append(ink)
        elif columns:
            glyphs.append(_Glyph(x - len(columns), columns))
            columns = []
            if len(glyphs) > 6:
                return None
    if columns or len(glyphs) != 6:
        return None

    # Require the baseline, letter heights and word space of "Count N".
    first, o, u, n, t, digit = glyphs
    size = first.height
    if not 0.02 * h <= size <= 0.06 * h or size < 16:
        return None
    if abs(first.x + digit.x + digit.width - w) > size * 0.5:
        return None
    # Android's navigation bar may shift the button above the midpoint.
    if abs((first.top + first.bottom) / 2 - h / 2) > h * (0.025 if platform == "ios" else 0.05):
        return None
    if any(abs(g.bottom - first.bottom) > size * 0.12 for g in glyphs):
        return None
    if not all(0.58 <= g.height / size <= 0.88 and 0.43 <= g.width / size <= 0.85 for g in (o, u, n)):
        return None
    if not (0.62 <= first.width / size <= 1.05 and 0.77 <= t.height / size <= 1.05
            and 0.25 <= t.width / size <= 0.60 and 0.88 <= digit.height / size <= 1.12):
        return None
    if not 0.25 <= (digit.x - t.x - t.width) / size <= 0.75 or not t.crossbar():
        return None
    # Midline intersections with Left, Right, Top, Bottom and Middle strokes.
    if [g.strokes() for g in glyphs[:5]] != ["LTB", "LRTB", "LRB", "LRT", "TBM"]:
        return None
    if expected == 0:
        return 0 if digit.is_zero() else None
    return 1 if digit.is_one() else None


def read_count(png: bytes, platform: str) -> int | None:
    """Return 0 or 1 only for a matching iOS or Android fixture screen."""
    if platform not in ("ios", "android") or not isinstance(png, bytes) or len(png) > 32 << 20:
        return None
    if not png.endswith(b"\0\0\0\0IEND\xaeB\x60\x82"):
        return None
    try:
        with Image.open(BytesIO(png), formats=["PNG"]) as image:
            w, h = image.size
            if (not 240 <= w < h <= 4800 or w * h > 10_000_000
                    or image.mode not in ("RGB", "RGBA") or image.is_animated):
                return None
            image.verify()
        with Image.open(BytesIO(png), formats=["PNG"]) as image:
            return _read(image, platform)
    except (OSError, ValueError, SyntaxError, Image.DecompressionBombError):
        return None
