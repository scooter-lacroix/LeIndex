"""Inert exact-version PyPI registry-response fixtures; no network calls."""
import importlib.util
import io
import json
from pathlib import Path
import unittest
from urllib.error import HTTPError

spec = importlib.util.spec_from_file_location(
    "pypi_release_state", Path(__file__).with_name("pypi-release-state.py")
)
state = importlib.util.module_from_spec(spec)
spec.loader.exec_module(state)


def response(version="2.2.1", types=("sdist", "bdist_wheel"), yanked=False):
    def open_url(_url, timeout):
        assert timeout == 30
        return io.StringIO(json.dumps({
            "info": {"version": version},
            "urls": [{"packagetype": kind, "yanked": yanked} for kind in types],
        }))
    return open_url


def failure(code):
    def open_url(url, timeout):
        raise HTTPError(url, code, "fixture", None, None)
    return open_url


class ReleaseStateTests(unittest.TestCase):
    def test_exact_complete_release(self):
        self.assertEqual(state.release_state("2.2.1", response()), "present")

    def test_missing_is_absent(self):
        self.assertEqual(state.release_state("2.2.1", failure(404)), "absent")

    def test_wrong_version_partial_or_yanked_rejected(self):
        for case in (response("2.2.0"), response(types=("sdist",)), response(yanked=True)):
            with self.subTest(case=case), self.assertRaises(ValueError):
                state.release_state("2.2.1", case)

    def test_other_http_errors_are_not_absence(self):
        for code in (403, 500):
            with self.subTest(code=code), self.assertRaises(HTTPError):
                state.release_state("2.2.1", failure(code))


if __name__ == "__main__":
    unittest.main()
