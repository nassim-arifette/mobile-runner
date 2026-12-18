"""Helpers for tests that start a Studio owner: its private link, and redaction.

Importing this module has no side effect, so `qmp.py`, which parses its own
arguments, uses it as `protocol.py` does.
"""
import re
from pathlib import Path

_TOKEN = re.compile(r"[0-9A-Fa-f]{32,}")
_LINK = re.compile(r"http://127\.0\.0\.1:([1-9][0-9]{0,4})/#([0-9a-f]{48})\n")


def redact(value):
    """Hides anything that could be a session token, in text bound for a log.

    Use it on every response, error and output that a test puts in an assertion
    message, an exception or a print.
    """
    if isinstance(value, bytes):
        value = value.decode("utf-8", "replace")
    return _TOKEN.sub("[redacted]", str(value))


def studio_link(line):
    """Returns the Studio link and the file that holds it, from Studio's first stderr line.

    With stderr not a terminal, Studio keeps its session token out of stderr. The
    line shows the address, then the private file with the link, last. The file is
    `studio-url-<port>.txt` in the runner home and holds the link and a newline.
    Every check fails without showing the token.
    """
    line = line.rstrip("\r\n")
    head, found, path = line.partition(" saved in ")
    assert found and path, f"unexpected first Studio line: {redact(line)!r}"
    path = Path(path)
    try:
        text = path.read_text(encoding="utf-8")
    except (OSError, UnicodeError) as error:
        raise AssertionError(f"cannot read the Studio link file: {redact(error)}") from None
    match = _LINK.fullmatch(text)
    assert match and int(match[1]) <= 65535, "the Studio link file does not hold one Studio link"
    port, token = match.groups()
    assert token not in line.lower(), "the Studio line holds the session token"
    assert head.endswith(f" on 127.0.0.1:{port}. Open the private link"), \
        f"{redact(line)!r} names another Studio than the one on port {port}"
    assert path.name == f"studio-url-{port}.txt", f"{redact(line)!r} names another file"
    return text.rstrip("\n"), path
