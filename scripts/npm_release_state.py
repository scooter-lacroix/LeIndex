#!/usr/bin/env python3
"""Read-only, exact public npm package state. No secrets, writes or redirects."""
import json
import re
import sys
from urllib.request import Request, build_opener, HTTPRedirectHandler

PACKAGE = "@leindex/mcp"
REGISTRY = "https://registry.npmjs.org/@leindex%2fmcp"
VERSION = re.compile(r"(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\Z")


def version_tuple(value):
    if not isinstance(value, str) or not VERSION.fullmatch(value) or len(value) > 32:
        raise ValueError("expected canonical stable version")
    return tuple(map(int, value.split(".")))


class NoRedirect(HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


def read_registry():
    request = Request(REGISTRY, headers={"Accept": "application/json", "Cache-Control": "no-cache"})
    with build_opener(NoRedirect()).open(request, timeout=30) as response:
        if response.status != 200 or response.geturl() != REGISTRY:
            raise ValueError("unexpected public npm response")
        body = response.read(16 * 1024 * 1024 + 1)
        if len(body) > 16 * 1024 * 1024:
            raise ValueError("npm response exceeds bound")
    return json.loads(body)


def release_state(version, data):
    target = version_tuple(version)
    if not isinstance(data, dict) or data.get("name") != PACKAGE:
        raise ValueError("unexpected npm package identity")
    versions, tags = data.get("versions"), data.get("dist-tags")
    if not isinstance(versions, dict) or not isinstance(tags, dict):
        raise ValueError("incomplete npm package record")
    latest = tags.get("latest")
    current = version_tuple(latest)
    latest_record = versions.get(latest)
    if not isinstance(latest_record, dict) or latest_record.get("name") != PACKAGE or latest_record.get("version") != latest:
        raise ValueError("invalid latest npm version record")
    if version in versions:
        record = versions[version]
        if not isinstance(record, dict) or record.get("name") != PACKAGE or record.get("version") != version:
            raise ValueError("invalid exact npm version record")
        return "present"
    if target <= current:
        return "older"
    return "absent"


def normal_plan(mode, token_present, state, public_release, needs_crates, needs_pypi):
    # Preserve the previous optional-token behavior when the variable is unset.
    # OIDC is deliberate and never requires or falls back to a secret.
    mode = mode or "token"
    if mode not in ("oidc", "token", "disabled"):
        raise ValueError("LEINDEX_NPM_PUBLISH_MODE must be oidc, token or disabled")
    configured = mode == "oidc" or mode == "token" and token_present
    if state not in ("present", "absent", "older", "unknown"):
        raise ValueError("unexpected npm state")
    recovery = configured and state == "absent" and public_release and not needs_crates and not needs_pypi
    needs_npm = configured and state == "absent" and not recovery
    status = ("recovery-required" if recovery else
              "publish-pending" if needs_npm else
              "present" if state == "present" else
              "newer-npm-version" if state == "older" else
              "unverified" if state == "unknown" else "not-configured")
    return {"mode": mode, "needs_npm": needs_npm, "recovery_required": recovery, "status": status}


def main():
    try:
        if len(sys.argv) == 2:
            version_tuple(sys.argv[1])
            print(release_state(sys.argv[1], read_registry()))
        elif len(sys.argv) == 8 and sys.argv[1] == "plan":
            _, _, mode, token, state, release, crates, pypi = sys.argv
            if any(x not in ("true", "false") for x in (token, release, crates, pypi)):
                raise ValueError("invalid release flags")
            print(json.dumps(normal_plan(mode, token == "true", state, release == "true",
                                       crates == "true", pypi == "true")))
        else:
            raise ValueError("expected exact version or plan arguments")
    except (ValueError, OSError, TypeError) as exc:
        # Do not turn HTTP failure, malformed data, or package-level 404 into absence.
        print(f"Unable to confirm public npm state ({type(exc).__name__})", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
