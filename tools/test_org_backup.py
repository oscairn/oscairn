#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-or-later
"""Unit tests for tools/org-backup.py (#286)."""
import importlib.util
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
SPEC = importlib.util.spec_from_file_location("org_backup", HERE / "org-backup.py")
mod = importlib.util.module_from_spec(SPEC)
sys.modules["org_backup"] = mod
SPEC.loader.exec_module(mod)


def _sample_graphql_page(has_next: bool = False, cursor: str | None = None) -> dict:
    return {
        "data": {
            "organization": {
                "projectV2": {
                    "id": "PVT_1",
                    "number": 1,
                    "title": "Oscairn Roadmap",
                    "shortDescription": "Main board",
                    "url": "https://github.com/orgs/oscairn/projects/1",
                    "closed": False,
                    "fields": {
                        "nodes": [
                            {"__typename": "ProjectV2SingleSelectField", "id": "F1", "name": "Status", "dataType": "SINGLE_SELECT", "options": [{"id": "O1", "name": "In Progress"}]},
                            {"__typename": "ProjectV2SingleSelectField", "id": "F2", "name": "Release", "dataType": "SINGLE_SELECT", "options": [{"id": "O2", "name": "v1.0"}]},
                            {"__typename": "ProjectV2SingleSelectField", "id": "F3", "name": "Priority", "dataType": "SINGLE_SELECT", "options": [{"id": "O3", "name": "P0"}]},
                            {"__typename": "ProjectV2SingleSelectField", "id": "F4", "name": "Effort", "dataType": "SINGLE_SELECT", "options": [{"id": "O4", "name": "M"}]},
                        ]
                    },
                    "items": {
                        "pageInfo": {"hasNextPage": has_next, "endCursor": cursor},
                        "nodes": [
                            {
                                "id": "PVTI_1",
                                "type": "ISSUE",
                                "isArchived": False,
                                "createdAt": "2026-11-26T00:00:00Z",
                                "updatedAt": "2026-12-27T00:00:00Z",
                                "fieldValues": {
                                    "nodes": [
                                        {"__typename": "ProjectV2ItemFieldSingleSelectValue", "name": "In Progress", "optionId": "O1", "field": {"name": "Status"}},
                                        {"__typename": "ProjectV2ItemFieldSingleSelectValue", "name": "v1.0", "optionId": "O2", "field": {"name": "Release"}},
                                        {"__typename": "ProjectV2ItemFieldSingleSelectValue", "name": "P0", "optionId": "O3", "field": {"name": "Priority"}},
                                        {"__typename": "ProjectV2ItemFieldSingleSelectValue", "name": "M", "optionId": "O4", "field": {"name": "Effort"}},
                                        {"__typename": "ProjectV2ItemFieldNumberValue", "number": 3, "field": {"name": "Points"}},
                                        {"__typename": "ProjectV2ItemFieldTextValue", "text": "weekly", "field": {"name": "Notes"}},
                                    ]
                                },
                                "content": {
                                    "__typename": "Issue",
                                    "id": "I_286",
                                    "number": 286,
                                    "title": "Back up the org off GitHub",
                                    "state": "OPEN",
                                    "url": "https://github.com/oscairn/oscairn/issues/286",
                                    "repository": {"nameWithOwner": "oscairn/oscairn", "isPrivate": False},
                                    "issueType": {"id": "IT_1", "name": "Task"},
                                    "parent": {"number": 288, "repository": {"nameWithOwner": "oscairn/oscairn"}},
                                    "subIssues": {"nodes": [{"number": 901, "title": "NAS sync", "state": "OPEN", "repository": {"nameWithOwner": "oscairn/oscairn"}}]},
                                    "blockedBy": {"nodes": [{"number": 278, "title": "Release pipeline", "state": "OPEN", "repository": {"nameWithOwner": "oscairn/oscairn"}}]},
                                    "blocking": {"nodes": []},
                                },
                            },
                            {
                                "id": "PVTI_2",
                                "type": "DRAFT_ISSUE",
                                "isArchived": False,
                                "createdAt": "2026-12-01T00:00:00Z",
                                "updatedAt": "2026-12-01T00:00:00Z",
                                "fieldValues": {"nodes": []},
                                "content": {
                                    "__typename": "DraftIssue",
                                    "id": "DI_1",
                                    "title": "Restore drill",
                                    "body": "Test restore into Forgejo",
                                },
                            },
                        ],
                    },
                }
            }
        }
    }


def test_parse_project_page_and_errors() -> None:
    meta, items, cursor = mod.parse_project_page(_sample_graphql_page(has_next=True, cursor="CUR_2"))
    assert meta["number"] == 1 and meta["title"] == "Oscairn Roadmap"
    assert len(meta["fields"]) == 4
    assert cursor == "CUR_2"
    assert len(items) == 2

    issue_item = items[0]
    assert issue_item["fields"] == {
        "Status": "In Progress",
        "Release": "v1.0",
        "Priority": "P0",
        "Effort": "M",
        "Points": 3,
        "Notes": "weekly",
    }
    issue = issue_item["issue"]
    assert issue["number"] == 286
    assert issue["issueType"] == "Task"
    assert issue["parent"] == {"repository": "oscairn/oscairn", "number": 288}
    assert issue["subIssues"][0]["number"] == 901
    assert issue["blockedBy"][0]["number"] == 278

    draft_item = items[1]
    assert draft_item["contentType"] == "DraftIssue"
    assert draft_item["draftIssue"]["title"] == "Restore drill"

    # GraphQL errors must raise BackupError
    try:
        mod.parse_project_page({"errors": [{"message": "INSUFFICIENT_SCOPES"}]})
    except mod.BackupError as exc:
        assert "INSUFFICIENT_SCOPES" in str(exc)
    else:
        raise AssertionError("GraphQL errors were not raised")


def test_parse_next_link_and_redaction() -> None:
    header = '<https://api.github.com/orgs/oscairn/repos?page=2>; rel="next", <https://api.github.com/orgs/oscairn/repos?page=5>; rel="last"'
    assert mod.parse_next_link(header) == "https://api.github.com/orgs/oscairn/repos?page=2"
    assert mod.parse_next_link('<https://api.github.com/orgs/oscairn/repos?page=1>; rel="prev"') is None
    assert mod.parse_next_link(None) is None

    secret = "ghp_superSecret+Token/123"
    leaked = f"https://x-access-token:{secret}@github.com/oscairn/private.git failed: {secret} ({mod.urllib.parse.quote(secret, safe='')})"
    cleaned = mod.redact_secret(leaked, [secret, ""])
    assert secret not in cleaned
    assert mod.urllib.parse.quote(secret, safe="") not in cleaned
    assert cleaned.count("[REDACTED]") == 3


def test_age_encryption_invocation_and_plaintext_removal() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        src = root / "private-repo"
        src.mkdir()
        (src / "secret.bundle").write_bytes(b"SENSITIVE-GIT-DATA")
        (src / "metadata").mkdir()
        (src / "metadata" / "issues.json").write_text("[]\n", encoding="utf-8")

        # Create a mock `age` executable that records its arguments and copies input to output.
        log_file = root / "age-args.json"
        mock_age = root / "mock-age"
        mock_age.write_text(
            f"#!{sys.executable}\n"
            "import json, pathlib, shutil, sys\n"
            f"pathlib.Path({str(log_file)!r}).write_text(json.dumps(sys.argv[1:]))\n"
            "args = sys.argv[1:]\n"
            "out_idx = args.index('-o') + 1\n"
            "shutil.copyfile(args[-1], args[out_idx])\n",
            encoding="utf-8",
        )
        mock_age.chmod(mock_age.stat().st_mode | stat.S_IEXEC)

        out_age = root / "private-repo.tar.gz.age"
        recipient = "age1ql3z7hjy54pw3hyww5ayyfg7zqgvc7w3j2elw8zmrj2kg5sfn9aqmcac8p"
        result = mod.encrypt_directory_with_age(src, out_age, recipient, age_bin=str(mock_age), remove_source=True)
        assert result == out_age
        assert out_age.is_file() and out_age.stat().st_size > 0
        assert not src.exists(), "plaintext directory must be removed after encryption"

        invoked = json.loads(log_file.read_text(encoding="utf-8"))
        assert invoked[0] == "-r" and invoked[1] == recipient
        assert invoked[2] == "-o" and invoked[3] == str(out_age)


def test_git_bundle_and_push_mirror() -> None:
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        origin = root / "origin"
        origin.mkdir()
        env = {
            **os.environ,
            "GIT_AUTHOR_NAME": "Oscairn Test",
            "GIT_AUTHOR_EMAIL": "test@oscairn.org",
            "GIT_COMMITTER_NAME": "Oscairn Test",
            "GIT_COMMITTER_EMAIL": "test@oscairn.org",
        }
        subprocess.run(["git", "init", "-b", "main", str(origin)], check=True, capture_output=True, env=env)
        (origin / "README.md").write_text("hello oscairn\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(origin), "add", "README.md"], check=True, capture_output=True, env=env)
        subprocess.run(["git", "-C", str(origin), "commit", "-m", "initial"], check=True, capture_output=True, env=env)

        backup_dir = root / "backup"
        bundle_path, mirror_dir = mod.backup_git_repo(str(origin), backup_dir, "oscairn", keep_mirror=True)
        assert bundle_path is not None and bundle_path.is_file()
        assert mirror_dir is not None and mirror_dir.is_dir()

        # Verify bundle can be cloned back cleanly
        restored = root / "restored"
        subprocess.run(["git", "clone", str(bundle_path), str(restored)], check=True, capture_output=True, env=env)
        assert (restored / "README.md").read_text(encoding="utf-8") == "hello oscairn\n"

        # Push mirror to a bare secondary repo
        secondary = root / "secondary.git"
        subprocess.run(["git", "init", "--bare", str(secondary)], check=True, capture_output=True, env=env)
        mod.push_git_mirror(mirror_dir, str(secondary))
        refs = subprocess.run(["git", "-C", str(secondary), "for-each-ref"], check=True, capture_output=True, text=True, env=env).stdout
        assert "refs/heads/main" in refs

        # Empty repo produces bundle_path=None without failing
        empty = root / "empty.git"
        subprocess.run(["git", "init", "--bare", str(empty)], check=True, capture_output=True, env=env)
        empty_bundle, empty_mirror = mod.backup_git_repo(str(empty), backup_dir / "empty", "empty", keep_mirror=False)
        assert empty_bundle is None and empty_mirror is None


class _FakeClient:
    def __init__(self, repos: list[dict]):
        self.repos = repos
        self.calls: list[str] = []

    def paginate(self, path: str) -> list:
        self.calls.append(path)
        if path.startswith("/orgs/"):
            return list(self.repos)
        return []

    def graphql(self, query: str, variables: dict) -> dict:
        self.calls.append("graphql")
        return _sample_graphql_page(has_next=False)


def test_dry_run_and_private_repo_gating() -> None:
    repos = [
        {"name": "oscairn", "private": False, "clone_url": "https://github.com/oscairn/oscairn.git", "has_wiki": False},
        {"name": "roland-private", "private": True, "clone_url": "https://github.com/oscairn/roland-private.git", "has_wiki": False},
    ]
    with tempfile.TemporaryDirectory() as tmp:
        out_dir = Path(tmp) / "should-not-be-created"

        # 1. Dry run with recipient succeeds without creating out_dir
        client = _FakeClient(repos)
        cfg = mod.BackupConfig(
            org="oscairn",
            out_dir=out_dir,
            age_recipient="age1testrecipient",
            mirror_base_url="https://gitlab.com/oscairn-backup",
            dry_run=True,
        )
        manifest = mod.run_backup(cfg, client=client)
        assert not out_dir.exists(), "dry-run must not create output directory"
        assert manifest["dryRun"] is True
        assert manifest["repoCount"] == 2
        by_name = {r["name"]: r for r in manifest["repos"]}
        assert by_name["oscairn"]["mirrorTarget"] == "https://gitlab.com/oscairn-backup/oscairn.git"
        assert by_name["roland-private"]["encrypted"] is True
        assert "mirrorTarget" not in by_name["roland-private"]

        # 2. Private repo without recipient and without skip/allow must fail
        try:
            mod.run_backup(mod.BackupConfig(org="oscairn", out_dir=out_dir, dry_run=True), client=_FakeClient(repos))
        except mod.BackupError as exc:
            assert "roland-private" in str(exc)
        else:
            raise AssertionError("unencrypted private repo was not refused")

        # 3. With skip_unencrypted_private=True, private repo is skipped cleanly
        manifest_skip = mod.run_backup(
            mod.BackupConfig(org="oscairn", out_dir=out_dir, skip_unencrypted_private=True, dry_run=True),
            client=_FakeClient(repos),
        )
        by_name_skip = {r["name"]: r for r in manifest_skip["repos"]}
        assert by_name_skip["roland-private"]["status"] == "skipped-unencrypted-private"
        assert by_name_skip["oscairn"]["status"] == "dry-run"


def test_workflow_gates_on_secrets() -> None:
    wf = (HERE.parent / ".github/workflows/org-backup.yml").read_text(encoding="utf-8")
    assert "schedule:" in wf and "workflow_dispatch:" in wf
    assert "ORG_BACKUP_TOKEN" in wf
    assert "BACKUP_AGE_RECIPIENT" in wf
    assert "BACKUP_NAS_KNOWN_HOSTS" in wf
    assert "--skip-unencrypted-private" in wf
    assert "tools/org-backup.py" in wf


def test_failed_git_clone_never_leaks_base64_token() -> None:
    import base64
    token = "ghp_superSecretTokenValue123456"
    b64 = base64.b64encode(f"x-access-token:{token}".encode("utf-8")).decode("ascii")
    with tempfile.TemporaryDirectory() as tmp:
        try:
            mod.backup_git_repo("https://127.0.0.1:1/nonexistent/repo.git", Path(tmp), "repo", token=token)
        except mod.BackupError as exc:
            msg = str(exc)
            assert token not in msg, f"raw token leaked: {msg}"
            assert b64 not in msg, f"base64 token leaked: {msg}"
            assert "http.extraHeader" not in msg, f"auth header leaked on CLI: {msg}"
        else:
            raise AssertionError("expected failing git clone to raise BackupError")


if __name__ == "__main__":
    test_parse_project_page_and_errors()
    test_parse_next_link_and_redaction()
    test_age_encryption_invocation_and_plaintext_removal()
    test_git_bundle_and_push_mirror()
    test_dry_run_and_private_repo_gating()
    test_workflow_gates_on_secrets()
    test_failed_git_clone_never_leaks_base64_token()
    print("org backup: ok")
