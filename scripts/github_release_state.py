#!/usr/bin/env python3
"""Read exact GitHub release admission evidence; unknown is never missing."""
import json
import os
import re
import subprocess
import sys

from npm_release_state import version_tuple
from npm_recovery import REPO, commit, require

TAG_PREFIX = "refs/tags/"
HTTP = re.compile(r"HTTP/\d+(?:\.\d+)? ([0-9]{3})(?: .*)?\Z")


def run(args, timeout=60):
    return subprocess.run(args, capture_output=True, text=True, timeout=timeout, check=False)


def parse_http(result):
    # gh --include prints one HTTP response with headers followed by the body.
    # An auth/transport/timeout exit without a verifiable HTTP response is unknown.
    head, separator, body = result.stdout.replace("\r\n", "\n").partition("\n\n")
    lines = head.splitlines()
    match = HTTP.fullmatch(lines[0]) if lines else None
    require(bool(separator and match), f"GitHub API did not return a complete HTTP response (exit {result.returncode})")
    status = int(match.group(1))
    require((status == 200 and result.returncode == 0) or
            (status == 404 and result.returncode == 1), f"GitHub API state unverified (HTTP {status}, exit {result.returncode})")
    data = json.loads(body)
    require(isinstance(data, dict), "unexpected GitHub response object")
    if status == 404:
        require(data.get("message") == "Not Found", "GitHub absence response unverified")
    return status, data


def api(endpoint, execute=run):
    return parse_http(execute(["gh", "api", "--hostname", "github.com", "--include", endpoint]))


def lookup_release(version, execute=run):
    version_tuple(version)
    endpoint = "repos/" + REPO
    wanted = "v" + version
    status, release = api(endpoint + "/releases/tags/" + wanted, execute)
    if status == 200:
        return validate_release(wanted, release)
    # Get-release-by-tag documents published releases. A 404 alone cannot rule
    # out a draft. Require the exact public repository identity and a complete
    # authenticated release listing (drafts included for contents-write callers).
    status, repo = api(endpoint, execute)
    require(status == 200 and repo.get("full_name") == REPO and repo.get("private") is False,
            "public repository identity unverified")
    # The release workflow declares contents:write on trusted master events.
    # If GitHub also reports repository permissions, an explicit no-push
    # answer contradicts that assumption and cannot establish draft absence.
    permissions = repo.get("permissions")
    if permissions is not None:
        require(isinstance(permissions, dict) and permissions.get("push") is True,
                "GitHub token cannot establish visibility of draft releases")
    listed = execute(["gh", "api", "--hostname", "github.com", "--paginate", "--slurp",
                      endpoint + "/releases?per_page=100"])
    require(listed.returncode == 0, f"GitHub release listing failed (exit {listed.returncode})")
    pages = json.loads(listed.stdout)
    require(isinstance(pages, list) and bool(pages) and all(isinstance(page, list) for page in pages),
            "invalid GitHub release listing")
    matches = []
    ids = set()
    for page in pages:
        for row in page:
            require(isinstance(row, dict) and isinstance(row.get("id"), int) and row["id"] > 0
                    and row["id"] not in ids and isinstance(row.get("tag_name"), str)
                    and isinstance(row.get("draft"), bool), "incomplete/ambiguous GitHub listing")
            ids.add(row["id"])
            if row["tag_name"] == wanted:
                matches.append(row)
    require(len(matches) <= 1, "ambiguous GitHub release for tag")
    if not matches:
        return None
    # Published tag lookup and listing must agree. A racing publication
    # requires a clean retry, never an assumed missing or draft release.
    require(matches[0].get("draft") is True, "GitHub published release lookup disagrees with listing")
    return validate_release(wanted, matches[0])


def validate_release(tag, data):
    require(data.get("tag_name") == tag and isinstance(data.get("id"), int) and data["id"] > 0
            and isinstance(data.get("draft"), bool) and data.get("prerelease") is False,
            "GitHub stable release identity unverified")
    commit(data.get("target_commitish"))
    return data


def parse_remote_tag(version, result):
    require(result.returncode == 0, "remote tag lookup failed")
    wanted = TAG_PREFIX + "v" + version
    refs = {}
    for line in result.stdout.splitlines():
        fields = line.split("\t")
        require(len(fields) == 2 and fields[1] in (wanted, wanted + "^{}"), "unexpected remote tag reference")
        sha, name = fields
        commit(sha)
        require(name not in refs, "ambiguous remote tag reference")
        refs[name] = sha
    if not refs:
        return None
    require(wanted in refs, "peeled tag without owning reference")
    return refs.get(wanted + "^{}", refs[wanted])


def release_admission(version, workflow_sha, release, tag_sha):
    version_tuple(version)
    commit(workflow_sha)
    if tag_sha is not None:
        commit(tag_sha)
    if release is None:
        require(tag_sha in (None, workflow_sha), "existing tag belongs to a different source")
        return {"state": "missing", "tag_commit": tag_sha}
    release = validate_release("v" + version, release)
    target = release["target_commitish"]
    if release["draft"]:
        require(target == workflow_sha and tag_sha in (None, workflow_sha),
                "draft release belongs to a different source")
        return {"state": "draft", "tag_commit": tag_sha}
    require(tag_sha == target, "public release and peeled tag disagree")
    return {"state": "public", "tag_commit": tag_sha}


def require_native_identity(tag_sha, workflow_sha):
    commit(workflow_sha)
    if tag_sha is not None:
        commit(tag_sha)
    require(tag_sha in (None, workflow_sha), "native build cannot rebuild another commit's tag")


def check_release(version, workflow_sha, execute=run):
    version_tuple(version)
    commit(workflow_sha)
    # Checkout fetches tags before this step. Compare both local and remote
    # peeled identities; a stale local tag or incomplete fetch is uncertainty.
    head = execute(["git", "rev-parse", "HEAD"])
    require(head.returncode == 0 and head.stdout.strip() == workflow_sha, "release checkout identity changed")
    release = lookup_release(version, execute)
    ref = TAG_PREFIX + "v" + version
    remote = parse_remote_tag(version, execute(["git", "ls-remote", "--tags", "origin", ref, ref + "^{}"]))
    local = execute(["git", "show-ref", "--verify", "--quiet", ref])
    require(local.returncode in (0, 1), "local tag lookup failed")
    if local.returncode == 0:
        peeled = execute(["git", "rev-parse", ref + "^{commit}"])
        require(peeled.returncode == 0 and peeled.stdout.strip() == remote, "local and remote peeled tag disagree")
    else:
        require(remote is None, "fetched local tag is absent from checkout")
    return release_admission(version, workflow_sha, release, remote)


def main():
    try:
        if len(sys.argv) == 4 and sys.argv[1] == "native-build":
            require_native_identity(sys.argv[2] or None, sys.argv[3])
            return
        require(os.environ.get("GITHUB_REPOSITORY") == REPO and bool(os.environ.get("GH_TOKEN")),
                "release check requires the owned repository and scoped workflow API")
        version, workflow_sha = sys.argv[1:]
        print(json.dumps(check_release(version, workflow_sha)))
    except ValueError as exc:
        # These messages are fixed validation reasons or JSON location errors;
        # never print raw response bodies, stderr, command environment or tokens.
        print(f"GitHub release admission refused: {exc}", file=sys.stderr)
        sys.exit(1)
    except (OSError, TypeError, subprocess.TimeoutExpired) as exc:
        print(f"GitHub release admission refused: {type(exc).__name__}", file=sys.stderr)
        sys.exit(1)


if __name__ == "__main__":
    main()
