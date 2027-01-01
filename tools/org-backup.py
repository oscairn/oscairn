#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Off-GitHub backup tool for the oscairn GitHub organization (#286).

Backs up:
  1. Organization Project V2 (default: Project 1) via GraphQL: items, field
     definitions, Status/Release/Priority/Effort values, issue types,
     sub-issues, parent links, and blocked-by/blocking relationships.
  2. Per-repository GitHub metadata via REST API: repo settings, issues,
     issue comments, pull requests, PR review comments, labels, milestones,
     and releases (including asset metadata).
  3. Per-repository bare Git mirrors and portable `.bundle` files (plus wiki
     mirrors/bundles when a wiki has commits).
  4. Optional `age` encryption for private repositories using a public
     recipient key so private material is never stored unencrypted.
  5. Optional `git push --mirror` to a secondary Git host (e.g. GitLab).

All tokens are passed via HTTP headers or environment variables and redacted
from logs and manifests. Designed to run standalone (e.g. to a local NAS) or
from `.github/workflows/org-backup.yml`.
"""
from __future__ import annotations

import argparse
import base64
from dataclasses import dataclass, field
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
from typing import Any, Callable
import urllib.error
import urllib.parse
import urllib.request


API_BASE = "https://api.github.com"
GRAPHQL_URL = "https://api.github.com/graphql"
USER_AGENT = "oscairn-org-backup/1.0"
DEFAULT_TIMEOUT = 60

PROJECT_V2_QUERY = """
query($org: String!, $number: Int!, $cursor: String) {
  organization(login: $org) {
    projectV2(number: $number) {
      id
      number
      title
      shortDescription
      url
      closed
      fields(first: 100) {
        nodes {
          __typename
          ... on ProjectV2Field {
            id
            name
            dataType
          }
          ... on ProjectV2SingleSelectField {
            id
            name
            dataType
            options {
              id
              name
            }
          }
          ... on ProjectV2IterationField {
            id
            name
            dataType
          }
        }
      }
      items(first: 100, after: $cursor) {
        pageInfo {
          hasNextPage
          endCursor
        }
        nodes {
          id
          type
          isArchived
          createdAt
          updatedAt
          fieldValues(first: 30) {
            nodes {
              __typename
              ... on ProjectV2ItemFieldTextValue {
                text
                field { ... on ProjectV2FieldCommon { name } }
              }
              ... on ProjectV2ItemFieldNumberValue {
                number
                field { ... on ProjectV2FieldCommon { name } }
              }
              ... on ProjectV2ItemFieldDateValue {
                date
                field { ... on ProjectV2FieldCommon { name } }
              }
              ... on ProjectV2ItemFieldSingleSelectValue {
                name
                optionId
                field { ... on ProjectV2FieldCommon { name } }
              }
              ... on ProjectV2ItemFieldIterationValue {
                title
                startDate
                duration
                field { ... on ProjectV2FieldCommon { name } }
              }
            }
          }
          content {
            __typename
            ... on Issue {
              id
              number
              title
              state
              url
              repository { nameWithOwner isPrivate }
              issueType { id name }
              parent {
                number
                repository { nameWithOwner }
              }
              subIssues(first: 50) {
                nodes {
                  number
                  title
                  state
                  repository { nameWithOwner }
                }
              }
              blockedBy(first: 50) {
                nodes {
                  number
                  title
                  state
                  repository { nameWithOwner }
                }
              }
              blocking(first: 50) {
                nodes {
                  number
                  title
                  state
                  repository { nameWithOwner }
                }
              }
            }
            ... on PullRequest {
              id
              number
              title
              state
              url
              merged
              repository { nameWithOwner isPrivate }
            }
            ... on DraftIssue {
              id
              title
              body
            }
          }
        }
      }
    }
  }
}
"""

_LINK_NEXT_RE = re.compile(r'<([^>]+)>;\s*rel="next"')
_REPO_NAME_RE = re.compile(r"^[A-Za-z0-9._-]+$")


class BackupError(RuntimeError):
    """Raised on fatal backup or configuration errors."""


def redact_secret(text: str, secrets: list[str] | tuple[str, ...]) -> str:
    """Replace any non-empty secret string (and URL/base64-encoded variants) with [REDACTED]."""
    out = text
    for secret in secrets:
        if not secret:
            continue
        out = out.replace(secret, "[REDACTED]")
        quoted = urllib.parse.quote(secret, safe="")
        if quoted != secret:
            out = out.replace(quoted, "[REDACTED]")
        b64 = base64.b64encode(f"x-access-token:{secret}".encode("utf-8")).decode("ascii")
        out = out.replace(b64, "[REDACTED]")
    return out


def parse_next_link(link_header: str | None) -> str | None:
    """Extract the `rel="next"` URL from a GitHub REST Link header."""
    if not link_header:
        return None
    match = _LINK_NEXT_RE.search(link_header)
    return match.group(1) if match else None


def parse_field_values(nodes: list[dict[str, Any]] | None) -> dict[str, Any]:
    """Flatten GraphQL ProjectV2ItemFieldValue nodes into {field_name: value}."""
    values: dict[str, Any] = {}
    for node in nodes or []:
        if not isinstance(node, dict):
            continue
        field_info = node.get("field") or {}
        name = field_info.get("name")
        if not name:
            continue
        typename = node.get("__typename", "")
        if typename == "ProjectV2ItemFieldSingleSelectValue":
            values[name] = node.get("name")
        elif typename == "ProjectV2ItemFieldTextValue":
            values[name] = node.get("text")
        elif typename == "ProjectV2ItemFieldNumberValue":
            values[name] = node.get("number")
        elif typename == "ProjectV2ItemFieldDateValue":
            values[name] = node.get("date")
        elif typename == "ProjectV2ItemFieldIterationValue":
            values[name] = {
                "title": node.get("title"),
                "startDate": node.get("startDate"),
                "duration": node.get("duration"),
            }
        else:
            for key in ("name", "text", "number", "date", "title"):
                if key in node:
                    values[name] = node[key]
                    break
    return values


def _normalize_issue_ref(node: dict[str, Any]) -> dict[str, Any]:
    repo = (node.get("repository") or {}).get("nameWithOwner")
    ref: dict[str, Any] = {
        "repository": repo,
        "number": node.get("number"),
    }
    if "title" in node:
        ref["title"] = node.get("title")
    if "state" in node:
        ref["state"] = node.get("state")
    return ref


def parse_project_page(payload: dict[str, Any]) -> tuple[dict[str, Any], list[dict[str, Any]], str | None]:
    """Parse one page of the Project V2 GraphQL response.

    Returns (project_meta, normalized_items, next_cursor).
    """
    if "errors" in payload and payload["errors"]:
        messages = "; ".join(str(e.get("message", e)) for e in payload["errors"])
        raise BackupError(f"GraphQL error: {messages}")
    org_data = (payload.get("data") or {}).get("organization")
    if not org_data:
        raise BackupError("GraphQL response missing organization data")
    project = org_data.get("projectV2")
    if not project:
        raise BackupError("GraphQL response missing projectV2 (check token read:project scope)")

    meta = {
        "id": project.get("id"),
        "number": project.get("number"),
        "title": project.get("title"),
        "shortDescription": project.get("shortDescription"),
        "url": project.get("url"),
        "closed": project.get("closed"),
        "fields": (project.get("fields") or {}).get("nodes") or [],
    }

    items_conn = project.get("items") or {}
    page_info = items_conn.get("pageInfo") or {}
    next_cursor = page_info.get("endCursor") if page_info.get("hasNextPage") else None

    normalized: list[dict[str, Any]] = []
    for raw in items_conn.get("nodes") or []:
        if not isinstance(raw, dict):
            continue
        fields = parse_field_values((raw.get("fieldValues") or {}).get("nodes"))
        content = raw.get("content") or {}
        content_type = content.get("__typename")
        entry: dict[str, Any] = {
            "id": raw.get("id"),
            "type": raw.get("type"),
            "isArchived": bool(raw.get("isArchived", False)),
            "createdAt": raw.get("createdAt"),
            "updatedAt": raw.get("updatedAt"),
            "fields": fields,
            "contentType": content_type,
        }
        if content_type == "Issue":
            repo_info = content.get("repository") or {}
            parent = content.get("parent")
            entry["issue"] = {
                "id": content.get("id"),
                "repository": repo_info.get("nameWithOwner"),
                "isPrivate": bool(repo_info.get("isPrivate", False)),
                "number": content.get("number"),
                "title": content.get("title"),
                "state": content.get("state"),
                "url": content.get("url"),
                "issueType": (content.get("issueType") or {}).get("name"),
                "parent": _normalize_issue_ref(parent) if isinstance(parent, dict) else None,
                "subIssues": [
                    _normalize_issue_ref(n)
                    for n in ((content.get("subIssues") or {}).get("nodes") or [])
                    if isinstance(n, dict)
                ],
                "blockedBy": [
                    _normalize_issue_ref(n)
                    for n in ((content.get("blockedBy") or {}).get("nodes") or [])
                    if isinstance(n, dict)
                ],
                "blocking": [
                    _normalize_issue_ref(n)
                    for n in ((content.get("blocking") or {}).get("nodes") or [])
                    if isinstance(n, dict)
                ],
            }
        elif content_type == "PullRequest":
            repo_info = content.get("repository") or {}
            entry["pullRequest"] = {
                "id": content.get("id"),
                "repository": repo_info.get("nameWithOwner"),
                "isPrivate": bool(repo_info.get("isPrivate", False)),
                "number": content.get("number"),
                "title": content.get("title"),
                "state": content.get("state"),
                "merged": bool(content.get("merged", False)),
                "url": content.get("url"),
            }
        elif content_type == "DraftIssue":
            entry["draftIssue"] = {
                "id": content.get("id"),
                "title": content.get("title"),
                "body": content.get("body"),
            }
        normalized.append(entry)

    return meta, normalized, next_cursor


class GitHubClient:
    """Minimal stdlib GitHub REST + GraphQL client."""

    def __init__(self, token: str, api_base: str = API_BASE, graphql_url: str = GRAPHQL_URL, timeout: int = DEFAULT_TIMEOUT):
        self.token = token
        self.api_base = api_base.rstrip("/")
        self.graphql_url = graphql_url
        self.timeout = timeout

    def _headers(self) -> dict[str, str]:
        headers = {
            "Accept": "application/vnd.github+json",
            "User-Agent": USER_AGENT,
            "X-GitHub-Api-Version": "2022-11-28",
        }
        if self.token:
            headers["Authorization"] = f"Bearer {self.token}"
        return headers

    def request_json(self, url: str, method: str = "GET", body: dict[str, Any] | None = None) -> tuple[Any, dict[str, str]]:
        data = json.dumps(body).encode("utf-8") if body is not None else None
        headers = self._headers()
        if data is not None:
            headers["Content-Type"] = "application/json"
        req = urllib.request.Request(url, data=data, headers=headers, method=method)
        try:
            with urllib.request.urlopen(req, timeout=self.timeout) as resp:
                raw = resp.read().decode("utf-8")
                resp_headers = {k.lower(): v for k, v in resp.headers.items()}
                return (json.loads(raw) if raw else None), resp_headers
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")[:400]
            raise BackupError(redact_secret(f"HTTP {exc.code} for {url}: {detail}", [self.token])) from exc
        except urllib.error.URLError as exc:
            raise BackupError(redact_secret(f"Request failed for {url}: {exc}", [self.token])) from exc

    def paginate(self, path: str) -> list[Any]:
        url: str | None = f"{self.api_base}{path}" if path.startswith("/") else path
        base_parsed = urllib.parse.urlparse(self.api_base)
        seen_urls: set[str] = set()
        results: list[Any] = []
        while url:
            if url in seen_urls:
                raise BackupError(f"Pagination loop detected at {url}")
            seen_urls.add(url)
            parsed = urllib.parse.urlparse(url)
            if (parsed.scheme, parsed.netloc) != (base_parsed.scheme, base_parsed.netloc):
                raise BackupError(f"Refusing cross-origin pagination link: {url}")
            page, headers = self.request_json(url)
            if isinstance(page, list):
                results.extend(page)
            elif page is not None:
                results.append(page)
            url = parse_next_link(headers.get("link"))
        return results

    def graphql(self, query: str, variables: dict[str, Any]) -> dict[str, Any]:
        payload, _ = self.request_json(
            self.graphql_url,
            method="POST",
            body={"query": query, "variables": variables},
        )
        if not isinstance(payload, dict):
            raise BackupError("Unexpected non-object GraphQL response")
        return payload


def dump_project_v2(client: GitHubClient, org: str, project_number: int) -> dict[str, Any]:
    """Dump all items and field definitions of an org Project V2."""
    cursor: str | None = None
    meta: dict[str, Any] | None = None
    all_items: list[dict[str, Any]] = []
    seen_cursors: set[str] = set()

    while True:
        payload = client.graphql(
            PROJECT_V2_QUERY,
            {"org": org, "number": project_number, "cursor": cursor},
        )
        page_meta, items, next_cursor = parse_project_page(payload)
        if meta is None:
            meta = page_meta
        all_items.extend(items)
        if not next_cursor:
            break
        if next_cursor in seen_cursors:
            raise BackupError(f"GraphQL pagination loop detected at cursor {next_cursor!r}")
        seen_cursors.add(next_cursor)
        cursor = next_cursor

    return {
        "exportedAt": datetime.now(timezone.utc).isoformat(),
        "organization": org,
        "project": meta or {},
        "itemCount": len(all_items),
        "items": all_items,
    }


def export_repo_metadata(client: GitHubClient, org: str, repo: dict[str, Any], out_dir: Path) -> dict[str, int]:
    """Export issues, PRs, comments, labels, milestones, and releases for one repo."""
    name = repo["name"]
    out_dir.mkdir(parents=True, exist_ok=True)
    endpoints = {
        "issues": f"/repos/{org}/{name}/issues?state=all&per_page=100",
        "issue_comments": f"/repos/{org}/{name}/issues/comments?per_page=100",
        "pulls": f"/repos/{org}/{name}/pulls?state=all&per_page=100",
        "pull_comments": f"/repos/{org}/{name}/pulls/comments?per_page=100",
        "labels": f"/repos/{org}/{name}/labels?per_page=100",
        "milestones": f"/repos/{org}/{name}/milestones?state=all&per_page=100",
        "releases": f"/repos/{org}/{name}/releases?per_page=100",
    }
    (out_dir / "repo.json").write_text(json.dumps(repo, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    counts: dict[str, int] = {}
    for key, path in endpoints.items():
        data = client.paginate(path)
        (out_dir / f"{key}.json").write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")
        counts[key] = len(data)
    return counts


def _git_auth_header(token: str) -> str:
    encoded = base64.b64encode(f"x-access-token:{token}".encode("utf-8")).decode("ascii")
    return f"AUTHORIZATION: basic {encoded}"


def _run_cmd(
    args: list[str],
    *,
    secrets: list[str] | tuple[str, ...] = (),
    cwd: Path | None = None,
    env: dict[str, str] | None = None,
    check: bool = True,
) -> subprocess.CompletedProcess[str]:
    run_env = os.environ.copy()
    run_env["GIT_TERMINAL_PROMPT"] = "0"
    if env:
        run_env.update(env)
    proc = subprocess.run(
        args,
        cwd=str(cwd) if cwd else None,
        env=run_env,
        capture_output=True,
        text=True,
    )
    if check and proc.returncode != 0:
        stderr = redact_secret(proc.stderr.strip(), secrets)
        stdout = redact_secret(proc.stdout.strip(), secrets)
        cmd_str = redact_secret(" ".join(args), secrets)
        raise BackupError(f"Command failed ({proc.returncode}): {cmd_str}\n{stderr or stdout}")
    return proc


def _repo_has_refs(mirror_dir: Path) -> bool:
    proc = _run_cmd(["git", "-C", str(mirror_dir), "for-each-ref", "--count=1", "--format=%(refname)"])
    return bool(proc.stdout.strip())


def backup_git_repo(
    clone_url: str,
    dest_dir: Path,
    bundle_name: str,
    *,
    token: str = "",
    keep_mirror: bool = False,
) -> tuple[Path | None, Path | None]:
    """Create a bare mirror and portable `.bundle` file for a Git repository.

    Returns (bundle_path_or_None_if_empty, mirror_dir_or_None).
    """
    dest_dir.mkdir(parents=True, exist_ok=True)
    mirror_dir = dest_dir / f"{bundle_name}.git"
    if mirror_dir.exists():
        shutil.rmtree(mirror_dir)

    git_args = ["git", "clone", "--mirror", "--quiet", clone_url, str(mirror_dir)]
    git_env: dict[str, str] | None = None
    if token and clone_url.startswith(("http://", "https://")):
        git_env = {
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": "http.extraHeader",
            "GIT_CONFIG_VALUE_0": _git_auth_header(token),
        }
    _run_cmd(git_args, secrets=[token], env=git_env)

    bundle_path: Path | None = None
    if _repo_has_refs(mirror_dir):
        bundle_path = dest_dir / f"{bundle_name}.bundle"
        _run_cmd(["git", "-C", str(mirror_dir), "bundle", "create", str(bundle_path), "--all"], secrets=[token])

    if not keep_mirror:
        shutil.rmtree(mirror_dir)
        return bundle_path, None
    return bundle_path, mirror_dir


def push_git_mirror(
    mirror_dir: Path,
    target_url: str,
    *,
    token: str = "",
) -> None:
    """Push a bare mirror to a secondary Git host without leaking credentials."""
    if not _repo_has_refs(mirror_dir):
        return
    git_args = ["git", "-C", str(mirror_dir), "push", "--mirror", target_url]
    git_env: dict[str, str] | None = None
    if token and target_url.startswith(("http://", "https://")):
        git_env = {
            "GIT_CONFIG_COUNT": "1",
            "GIT_CONFIG_KEY_0": "http.extraHeader",
            "GIT_CONFIG_VALUE_0": _git_auth_header(token),
        }
    _run_cmd(git_args, secrets=[token], env=git_env)


def encrypt_directory_with_age(
    source_dir: Path,
    output_age_file: Path,
    recipient: str,
    *,
    age_bin: str = "age",
    remove_source: bool = True,
) -> Path:
    """Pack `source_dir` into a gzipped tarball and encrypt it with `age`."""
    if not recipient.strip():
        raise BackupError("age recipient key is empty")
    if shutil.which(age_bin) is None and not Path(age_bin).is_file():
        raise BackupError(f"age binary not found: {age_bin}")

    output_age_file.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as tmp:
        tar_path = Path(tmp) / "archive.tar.gz"
        with tarfile.open(tar_path, "w:gz") as tar:
            for item in sorted(source_dir.rglob("*")):
                tar.add(item, arcname=item.relative_to(source_dir).as_posix(), recursive=False)
        _run_cmd([age_bin, "-r", recipient.strip(), "-o", str(output_age_file), str(tar_path)])

    if remove_source:
        shutil.rmtree(source_dir)
    return output_age_file


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1 << 20), b""):
            digest.update(chunk)
    return digest.hexdigest()


def write_checksums(out_dir: Path) -> Path:
    """Write SHA256SUMS.txt for all files under `out_dir` (excluding SHA256SUMS.txt)."""
    lines: list[str] = []
    for path in sorted(out_dir.rglob("*")):
        if not path.is_file() or path.name == "SHA256SUMS.txt":
            continue
        rel = path.relative_to(out_dir).as_posix()
        lines.append(f"{sha256_file(path)}  {rel}")
    sums_path = out_dir / "SHA256SUMS.txt"
    sums_path.write_text("\n".join(lines) + ("\n" if lines else ""), encoding="utf-8")
    return sums_path


@dataclass
class BackupConfig:
    org: str = "oscairn"
    out_dir: Path = field(default_factory=lambda: Path("org-backup"))
    project_number: int = 1
    token: str = ""
    include_repos: list[str] = field(default_factory=list)
    exclude_repos: list[str] = field(default_factory=list)
    age_recipient: str = ""
    age_bin: str = "age"
    allow_unencrypted_private: bool = False
    skip_unencrypted_private: bool = False
    mirror_base_url: str = ""
    mirror_private_base_url: str = ""
    mirror_token: str = ""
    include_git: bool = True
    include_metadata: bool = True
    include_project: bool = True
    dry_run: bool = False


def _validate_repo_name(name: str) -> None:
    if not _REPO_NAME_RE.fullmatch(name) or name in (".", ".."):
        raise BackupError(f"Unsafe repository name: {name!r}")


def _mirror_url_for(base_url: str, repo_name: str) -> str:
    return f"{base_url.rstrip('/')}/{repo_name}.git"


def run_backup(
    config: BackupConfig,
    *,
    client: GitHubClient | None = None,
    git_backup_fn: Callable[..., tuple[Path | None, Path | None]] = backup_git_repo,
    git_push_fn: Callable[..., None] = push_git_mirror,
    encrypt_fn: Callable[..., Path] = encrypt_directory_with_age,
) -> dict[str, Any]:
    """Execute the organization backup according to `config` and return the manifest."""
    _validate_repo_name(config.org)
    gh = client or GitHubClient(config.token)
    started_at = datetime.now(timezone.utc).isoformat()
    manifest: dict[str, Any] = {
        "schemaVersion": 1,
        "startedAt": started_at,
        "organization": config.org,
        "dryRun": config.dry_run,
        "project": None,
        "repos": [],
    }

    if not config.dry_run:
        config.out_dir.mkdir(parents=True, exist_ok=True)

    # 1. Org Project V2 GraphQL dump
    if config.include_project:
        if config.dry_run:
            manifest["project"] = {
                "number": config.project_number,
                "status": "dry-run",
            }
        else:
            project_dump = dump_project_v2(gh, config.org, config.project_number)
            if config.skip_unencrypted_private and not config.age_recipient:
                filtered = [
                    it for it in project_dump.get("items", [])
                    if not ((it.get("content") or {}).get("repository") or {}).get("isPrivate", False)
                ]
                project_dump["items"] = filtered
                project_dump["itemCount"] = len(filtered)
            project_path = config.out_dir / f"project-{config.project_number}.json"
            project_path.write_text(json.dumps(project_dump, indent=2, sort_keys=True) + "\n", encoding="utf-8")
            manifest["project"] = {
                "number": config.project_number,
                "title": (project_dump.get("project") or {}).get("title"),
                "itemCount": project_dump["itemCount"],
                "file": project_path.name,
            }

    # 2. Discover repositories
    repos = gh.paginate(f"/orgs/{config.org}/repos?type=all&per_page=100")
    include_set = set(config.include_repos)
    exclude_set = set(config.exclude_repos)
    selected = [
        r for r in sorted(repos, key=lambda x: x["name"].lower())
        if (not include_set or r["name"] in include_set) and r["name"] not in exclude_set
    ]

    for repo in selected:
        name = repo["name"]
        _validate_repo_name(name)
        is_private = bool(repo.get("private", False))
        needs_encryption = is_private
        entry: dict[str, Any] = {
            "name": name,
            "private": is_private,
            "encrypted": False,
            "status": "ok",
        }

        if needs_encryption and not config.age_recipient:
            if config.skip_unencrypted_private:
                entry["status"] = "skipped-unencrypted-private"
                manifest["repos"].append(entry)
                continue
            if not config.allow_unencrypted_private:
                raise BackupError(
                    f"Private repository {name!r} requires --private-age-recipient (or BACKUP_AGE_RECIPIENT); "
                    "pass --skip-unencrypted-private to skip private repos or --allow-unencrypted-private for local trusted storage"
                )

        if config.dry_run:
            entry["status"] = "dry-run"
            entry["encrypted"] = bool(needs_encryption and config.age_recipient)
            if config.mirror_base_url and not is_private:
                entry["mirrorTarget"] = _mirror_url_for(config.mirror_base_url, name)
            elif config.mirror_private_base_url and is_private:
                entry["mirrorTarget"] = _mirror_url_for(config.mirror_private_base_url, name)
            manifest["repos"].append(entry)
            continue

        repo_dir = config.out_dir / "repos" / name
        repo_dir.mkdir(parents=True, exist_ok=True)

        try:
            if config.include_metadata:
                entry["metadata"] = export_repo_metadata(gh, config.org, repo, repo_dir / "metadata")

            mirror_target = ""
            if config.mirror_base_url and not is_private:
                mirror_target = _mirror_url_for(config.mirror_base_url, name)
            elif config.mirror_private_base_url and is_private:
                mirror_target = _mirror_url_for(config.mirror_private_base_url, name)

            if config.include_git:
                clone_url = repo.get("clone_url") or f"https://github.com/{config.org}/{name}.git"
                bundle_path, mirror_dir = git_backup_fn(
                    clone_url,
                    repo_dir,
                    name,
                    token=config.token,
                    keep_mirror=bool(mirror_target),
                )
                entry["bundle"] = bundle_path.name if bundle_path else None
                if mirror_target and mirror_dir is not None:
                    try:
                        git_push_fn(mirror_dir, mirror_target, token=config.mirror_token)
                        entry["mirrored"] = True
                    finally:
                        if mirror_dir.exists():
                            shutil.rmtree(mirror_dir)

                if repo.get("has_wiki"):
                    wiki_url = clone_url[:-4] + ".wiki.git" if clone_url.endswith(".git") else clone_url + ".wiki.git"
                    try:
                        wiki_bundle, _ = git_backup_fn(
                            wiki_url,
                            repo_dir,
                            f"{name}.wiki",
                            token=config.token,
                            keep_mirror=False,
                        )
                        entry["wikiBundle"] = wiki_bundle.name if wiki_bundle else None
                    except BackupError:
                        entry["wikiBundle"] = None

            if needs_encryption and config.age_recipient:
                encrypted_path = config.out_dir / "repos" / f"{name}.tar.gz.age"
                encrypt_fn(
                    repo_dir,
                    encrypted_path,
                    config.age_recipient,
                    age_bin=config.age_bin,
                    remove_source=True,
                )
                entry["encrypted"] = True
                entry["encryptedArchive"] = encrypted_path.name
        except Exception:
            if needs_encryption and repo_dir.exists():
                shutil.rmtree(repo_dir, ignore_errors=True)
            raise

        manifest["repos"].append(entry)

    manifest["finishedAt"] = datetime.now(timezone.utc).isoformat()
    manifest["repoCount"] = len(manifest["repos"])

    if not config.dry_run:
        (config.out_dir / "manifest.json").write_text(
            json.dumps(manifest, indent=2, sort_keys=True) + "\n",
            encoding="utf-8",
        )
        write_checksums(config.out_dir)

    return manifest


def parse_args(argv: list[str] | None = None) -> BackupConfig:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--org", default="oscairn", help="GitHub organization to back up (default: oscairn)")
    parser.add_argument("--out", type=Path, default=Path("org-backup"), help="Output directory for backup artifacts")
    parser.add_argument("--project-number", type=int, default=1, help="Org Project V2 number to dump (default: 1)")
    parser.add_argument("--token-env", default="ORG_BACKUP_TOKEN", help="Env var holding the GitHub token (fallback: GITHUB_TOKEN)")
    parser.add_argument("--include-repos", default="", help="Comma-separated list of repo names to include")
    parser.add_argument("--exclude-repos", default="", help="Comma-separated list of repo names to exclude")
    parser.add_argument("--private-age-recipient", default=os.environ.get("BACKUP_AGE_RECIPIENT", ""), help="age public key for encrypting private repos")
    parser.add_argument("--age-bin", default="age", help="Path to age executable (default: age)")
    parser.add_argument("--allow-unencrypted-private", action="store_true", help="Allow storing private repos unencrypted (local trusted NAS only)")
    parser.add_argument("--skip-unencrypted-private", action="store_true", help="Skip private repos when no age recipient is configured")
    parser.add_argument("--mirror-base-url", default=os.environ.get("BACKUP_MIRROR_BASE_URL", ""), help="Secondary Git host base URL for public repo push-mirrors")
    parser.add_argument("--mirror-private-base-url", default=os.environ.get("BACKUP_MIRROR_PRIVATE_BASE_URL", ""), help="Secondary Git host base URL for private repo push-mirrors")
    parser.add_argument("--mirror-token-env", default="BACKUP_MIRROR_TOKEN", help="Env var holding the secondary Git host token")
    parser.add_argument("--no-git", action="store_true", help="Skip git mirror/bundle creation")
    parser.add_argument("--no-metadata", action="store_true", help="Skip per-repo issues/PRs/releases metadata export")
    parser.add_argument("--no-project", action="store_true", help="Skip org Project V2 GraphQL dump")
    parser.add_argument("--dry-run", action="store_true", help="Plan the backup without writing files or cloning repos")
    ns = parser.parse_args(argv)

    token = os.environ.get(ns.token_env) or os.environ.get("GITHUB_TOKEN") or ""
    mirror_token = os.environ.get(ns.mirror_token_env, "")
    include = [r.strip() for r in ns.include_repos.split(",") if r.strip()]
    exclude = [r.strip() for r in ns.exclude_repos.split(",") if r.strip()]

    return BackupConfig(
        org=ns.org,
        out_dir=ns.out,
        project_number=ns.project_number,
        token=token,
        include_repos=include,
        exclude_repos=exclude,
        age_recipient=ns.private_age_recipient.strip(),
        age_bin=ns.age_bin,
        allow_unencrypted_private=ns.allow_unencrypted_private,
        skip_unencrypted_private=ns.skip_unencrypted_private,
        mirror_base_url=ns.mirror_base_url.strip(),
        mirror_private_base_url=ns.mirror_private_base_url.strip(),
        mirror_token=mirror_token,
        include_git=not ns.no_git,
        include_metadata=not ns.no_metadata,
        include_project=not ns.no_project,
        dry_run=ns.dry_run,
    )


def main(argv: list[str] | None = None) -> int:
    config = parse_args(argv)
    try:
        manifest = run_backup(config)
    except BackupError as exc:
        print(f"org-backup: {exc}", file=sys.stderr)
        return 1
    print(json.dumps(manifest, indent=2, sort_keys=True))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
