#!/usr/bin/env python3
"""Check exact public PyPI release presence without downloading or publishing."""
import json
import sys
from urllib.error import HTTPError, URLError
from urllib.parse import quote
from urllib.request import urlopen


def release_state(version, open_url=urlopen):
    url = f"https://pypi.org/pypi/leindex/{quote(version, safe='')}/json"
    try:
        with open_url(url, timeout=30) as response:
            data = json.load(response)
    except HTTPError as exc:
        if exc.code == 404:
            return "absent"
        raise
    info = data.get("info", {})
    files = {item.get("packagetype") for item in data.get("urls", []) if not item.get("yanked", False)}
    if info.get("version") != version or not {"sdist", "bdist_wheel"} <= files:
        raise ValueError("PyPI returned a mismatched, incomplete or yanked release")
    return "present"


if __name__ == "__main__":
    try:
        print(release_state(sys.argv[1]))
    except (HTTPError, URLError, ValueError, OSError, IndexError) as exc:
        print(f"Unable to determine PyPI release status: {exc}", file=sys.stderr)
        sys.exit(1)
