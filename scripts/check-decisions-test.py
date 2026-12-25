#!/usr/bin/env python3
"""Self-tests for scripts/check-decisions.py using isolated temporary fixtures."""
from __future__ import annotations

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "check-decisions.py"
REAL_ARCHIVE = ROOT / "docs" / "decisions.md"
REAL_README = ROOT / "docs" / "decisions" / "README.md"


def run_check(
    tree: Path | None,
    *,
    expected_ok: bool,
    expected_texts: tuple[str, ...] = (),
    label: str = "",
) -> str:
    cmd = [sys.executable, str(SCRIPT)]
    if tree is not None:
        cmd.extend(["--root", str(tree)])
    result = subprocess.run(
        cmd,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    if expected_ok:
        assert result.returncode == 0, f"{label} failed unexpectedly:\n{result.stdout}"
    else:
        assert result.returncode != 0, f"{label} passed unexpectedly:\n{result.stdout}"
    for text in expected_texts:
        assert text in result.stdout, f"{label} missing {text!r} in:\n{result.stdout}"
    return result.stdout


def make_fixture(tmp_dir: str, *, include_readme: bool = True) -> Path:
    tree = Path(tmp_dir)
    docs_dir = tree / "docs"
    decisions_dir = docs_dir / "decisions"
    decisions_dir.mkdir(parents=True, exist_ok=True)
    shutil.copy2(REAL_ARCHIVE, docs_dir / "decisions.md")
    if include_readme and REAL_README.is_file():
        shutil.copy2(REAL_README, decisions_dir / "README.md")
    return tree


def decision_doc(
    *,
    decision_id: str = "D-104",
    title: str = "Sample decision",
    date: str = "2026-12-25",
    status: str = "decided",
    story: str = "epic-1 S1",
    amends: str | None = "[]",
    body: str = "Decision rationale.\n",
) -> str:
    lines = [
        "---",
        f"id: {decision_id}",
        f'title: "{title}"',
        f'date: "{date}"',
        f"status: {status}",
        f'story: "{story}"',
    ]
    if amends is not None:
        lines.append(f"amends: {amends}")
    lines.append("---")
    lines.append("")
    lines.append(body)
    return "\n".join(lines)


def write_decision(tree: Path, filename: str, content: str) -> Path:
    path = tree / "docs" / "decisions" / filename
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(content, encoding="utf-8")
    return path


def git_run(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    env = {
        k: v
        for k, v in os.environ.items()
        if not k.startswith("GIT_")
    }
    env["GIT_CONFIG_GLOBAL"] = os.devnull
    env["GIT_CONFIG_SYSTEM"] = os.devnull
    return subprocess.run(
        ["git", *args],
        cwd=repo,
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        check=True,
    )


def test_clean_repo() -> None:
    # Live repository check must assert only durable invariants so adding D-104+ never breaks tests.
    run_check(
        None,
        expected_ok=True,
        expected_texts=("decisions: passed", "101 archived up to D-103", "next free: D-"),
        label="real repo baseline",
    )
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-empty-") as tmp:
        tree = make_fixture(tmp, include_readme=False)
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "0 sharded", "next free: D-104"),
            label="empty docs/decisions dir",
        )
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-readme-") as tmp:
        tree = make_fixture(tmp, include_readme=True)
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "0 sharded", "next free: D-104"),
            label="docs/decisions dir with README.md only",
        )


def test_append_to_frozen_archive() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-append-") as tmp:
        tree = make_fixture(tmp)
        archive = tree / "docs" / "decisions.md"
        original = archive.read_text(encoding="utf-8")

        archive.write_text(
            original + "\n## D-104 — Appended after freeze\n\nBody.\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions.md", "D-104", "D-103", "next free: D-104"),
            label="append D-104 to frozen archive",
        )

        # CommonMark H2 variants: tab separator and up to 3 leading spaces.
        archive.write_text(
            original + "\n##\tD-104 — Tabbed heading\n\nBody.\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions.md", "D-104", "frozen ceiling D-103"),
            label="append tabbed H2 D-104 to frozen archive",
        )

        archive.write_text(
            original + "\n   ## D-104 — Indented CommonMark H2\n\nBody.\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions.md", "D-104", "frozen ceiling D-103"),
            label="append 3-space indented H2 D-104 to frozen archive",
        )

        # Appending H3 or trailing prose to D-103 is caught by the body SHA-256 check.
        archive.write_text(
            original + "\n### D-104 — Sneaky H3 append\n\nBody.\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("frozen archive body (D-1..D-103) changed",),
            label="append H3 D-104 to frozen archive",
        )


def test_mutate_or_duplicate_frozen_archive() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-mutate-") as tmp:
        tree = make_fixture(tmp)
        archive = tree / "docs" / "decisions.md"
        original = archive.read_text(encoding="utf-8")

        # Editing top freeze banner above `## D-1` stays allowed.
        archive.write_text(
            original.replace("Never append new", "Do not append new", 1),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "0 sharded", "next free: D-104"),
            label="top banner edit above D-1 allowed",
        )

        # Silently editing archived body prose inside D-1..D-103 is rejected.
        archive.write_text(
            original.replace("deliberate deferral", "quietly edited deferral", 1),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("frozen archive body (D-1..D-103) changed",),
            label="silent body edit in archived D-1",
        )

        # Tamper with an existing archived heading.
        archive.write_text(
            original.replace(
                "## D-42 — A file that is not on this device has no file at its path",
                "## D-42 — Silently edited heading",
                1,
            ),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("frozen archive headings changed",),
            label="mutated frozen archive heading",
        )

        # Duplicate archived ID inside docs/decisions.md.
        archive.write_text(
            original + "\n## D-42 — Duplicate archived heading\n\nBody.\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("duplicate archived decision id D-42",),
            label="duplicate archived heading",
        )

        # Non-UTF-8 archive yields a clean error rather than a traceback.
        archive.write_bytes(b"\xff\xfe\x00not utf-8")
        out = run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions.md: file is not valid UTF-8",),
            label="non-UTF-8 docs/decisions.md",
        )
        assert "Traceback" not in out, f"unexpected traceback:\n{out}"


def test_duplicate_sharded_id_and_git_merge() -> None:
    # Direct duplicate check.
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-dup-") as tmp:
        tree = make_fixture(tmp)
        write_decision(tree, "D-104-alpha.md", decision_doc(decision_id="D-104", title="Alpha"))
        write_decision(tree, "D-104-beta.md", decision_doc(decision_id="D-104", title="Beta"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=(
                "duplicate decision id D-104",
                "docs/decisions/D-104-alpha.md",
                "docs/decisions/D-104-beta.md",
                "next free: D-105",
            ),
            label="duplicate D-104 across two files",
        )

    # Real git merge simulation: two parallel branches claiming D-104 merge with 0 text conflicts,
    # then check-decisions.py flags both files and prints next free: D-105.
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-git-dup-") as tmp:
        repo = make_fixture(tmp)
        git_run(repo, "init", "-b", "main")
        git_run(repo, "config", "user.name", "Test")
        git_run(repo, "config", "user.email", "test@example.com")
        git_run(repo, "config", "commit.gpgsign", "false")
        git_run(repo, "add", ".")
        git_run(repo, "commit", "-m", "base archive")

        git_run(repo, "checkout", "-b", "lane-a")
        write_decision(repo, "D-104-alpha.md", decision_doc(decision_id="D-104", title="Alpha"))
        git_run(repo, "add", "docs/decisions/D-104-alpha.md")
        git_run(repo, "commit", "-m", "add D-104 alpha")

        git_run(repo, "checkout", "main")
        git_run(repo, "checkout", "-b", "lane-b")
        write_decision(repo, "D-104-beta.md", decision_doc(decision_id="D-104", title="Beta"))
        git_run(repo, "add", "docs/decisions/D-104-beta.md")
        git_run(repo, "commit", "-m", "add D-104 beta")

        # Merge lane-a into lane-b: distinct files => 0 text conflicts.
        merge_out = git_run(repo, "merge", "--no-edit", "lane-a")
        assert merge_out.returncode == 0
        run_check(
            repo,
            expected_ok=False,
            expected_texts=(
                "duplicate decision id D-104",
                "docs/decisions/D-104-alpha.md",
                "docs/decisions/D-104-beta.md",
                "next free: D-105",
            ),
            label="git merge duplicate D-104",
        )

    # Real git merge simulation: distinct IDs D-104 and D-105 merge with 0 conflicts and pass.
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-git-clean-") as tmp:
        repo = make_fixture(tmp)
        git_run(repo, "init", "-b", "main")
        git_run(repo, "config", "user.name", "Test")
        git_run(repo, "config", "user.email", "test@example.com")
        git_run(repo, "config", "commit.gpgsign", "false")
        git_run(repo, "add", ".")
        git_run(repo, "commit", "-m", "base archive")

        git_run(repo, "checkout", "-b", "lane-a")
        write_decision(repo, "D-104-alpha.md", decision_doc(decision_id="D-104", title="Alpha"))
        git_run(repo, "add", "docs/decisions/D-104-alpha.md")
        git_run(repo, "commit", "-m", "add D-104 alpha")

        git_run(repo, "checkout", "main")
        git_run(repo, "checkout", "-b", "lane-b")
        write_decision(repo, "D-105-beta.md", decision_doc(decision_id="D-105", title="Beta"))
        git_run(repo, "add", "docs/decisions/D-105-beta.md")
        git_run(repo, "commit", "-m", "add D-105 beta")

        merge_out = git_run(repo, "merge", "--no-edit", "lane-a")
        assert merge_out.returncode == 0
        run_check(
            repo,
            expected_ok=True,
            expected_texts=("decisions: passed", "2 sharded", "next free: D-106"),
            label="git merge distinct D-104 and D-105",
        )


def test_filename_frontmatter_mismatch() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-mismatch-") as tmp:
        tree = make_fixture(tmp)
        write_decision(tree, "D-104-alpha.md", decision_doc(decision_id="D-105", title="Mismatch"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-104-alpha.md", "D-104", "D-105"),
            label="filename vs frontmatter id mismatch",
        )


def test_sharded_claims_archived_id() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-archived-") as tmp:
        tree = make_fixture(tmp)
        write_decision(tree, "D-103-clash.md", decision_doc(decision_id="D-103", title="Clash"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=(
                "docs/decisions/D-103-clash.md",
                "D-103",
                "frozen ceiling D-103",
                "next free: D-104",
            ),
            label="sharded file claiming archived D-103",
        )


def test_amends_validation() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-amends-") as tmp:
        tree = make_fixture(tmp)
        # Valid amends targeting archived D-42.
        write_decision(
            tree,
            "D-104-valid-amends.md",
            decision_doc(decision_id="D-104", title="Amends D-42", amends='["D-42"]'),
        )
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "1 sharded", "next free: D-105"),
            label="valid amends D-42",
        )

        # Valid block-list amends targeting both archived D-42 and sharded D-104.
        write_decision(
            tree,
            "D-105-block-amends.md",
            "---\n"
            "id: D-105\n"
            'title: "Amends with # hash inside quotes" # inline comment\n'
            "date: 2026-12-25 # unquoted ISO date\n"
            "status: amended # inline status comment\n"
            'story: "epic-1 S1"\n'
            "amends:\n"
            "  - D-42\n"
            '  - "D-104" # targets another sharded decision\n'
            "---\n\nBody.\n",
        )
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "2 sharded", "next free: D-106"),
            label="valid block-list amends + comments",
        )

        # Unknown amends target D-999.
        bad = write_decision(
            tree,
            "D-106-unknown-amends.md",
            decision_doc(decision_id="D-106", title="Unknown target", amends='["D-999"]'),
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-106-unknown-amends.md", "unknown amends target D-999"),
            label="unknown amends D-999",
        )

        # Unknown amends targeting historical gap D-19 (not in docs/decisions.md).
        bad.write_text(
            decision_doc(decision_id="D-106", title="Gap target", amends='["D-19"]'),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("unknown amends target D-19",),
            label="unknown amends gap D-19",
        )

        # Self-amendment is rejected.
        bad.write_text(
            decision_doc(decision_id="D-106", title="Self amend", amends='["D-106"]'),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("cannot amend itself",),
            label="self-amendment rejected",
        )

        # Scalar amends is rejected.
        bad.write_text(
            decision_doc(decision_id="D-106", title="Scalar amends", amends='"D-42"'),
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("'amends' must be a YAML list",),
            label="scalar amends rejected",
        )


def test_frontmatter_and_filename_validation() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-schema-") as tmp:
        tree = make_fixture(tmp)

        # Invalid status.
        p = write_decision(
            tree,
            "D-104-bad-status.md",
            decision_doc(decision_id="D-104", status="approved"),
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("invalid frontmatter status 'approved'",),
            label="invalid status",
        )
        p.unlink()

        # Missing required fields (no story, empty title).
        p = write_decision(
            tree,
            "D-104-missing.md",
            "---\nid: D-104\ntitle: \"\"\ndate: \"2026-12-25\"\nstatus: deferred\n---\n\nBody.\n",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("'title'", "'story'"),
            label="missing required frontmatter fields",
        )
        p.unlink()

        # Invalid calendar date.
        p = write_decision(
            tree,
            "D-104-bad-date.md",
            decision_doc(decision_id="D-104", date="2026-02-30"),
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("invalid calendar date",),
            label="invalid calendar date",
        )
        p.unlink()

        # Missing frontmatter entirely.
        p = write_decision(tree, "D-104-no-fm.md", "# D-104\n\nNo frontmatter.\n")
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("missing YAML frontmatter",),
            label="missing frontmatter",
        )
        p.unlink()

        # Bad filename grammar (uppercase / underscore).
        p = write_decision(tree, "D-104-Bad_Slug.md", decision_doc(decision_id="D-104"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("filename must match",),
            label="invalid filename grammar",
        )
        p.unlink()

        # Leading zero in 4-digit filename for 3-digit ID (> frozen ceiling) includes fix hint.
        p = write_decision(tree, "D-0104-leading-zero.md", decision_doc(decision_id="D-104"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("non-canonical leading zero", "use D-104-leading-zero.md"),
            label="non-canonical leading zero > 103",
        )
        p.unlink()

        # Leading zero for ID <= frozen ceiling must NOT emit a contradictory `use D-19-...` hint.
        p = write_decision(tree, "D-019-frozen-leading-zero.md", decision_doc(decision_id="D-19"))
        out = run_check(
            tree,
            expected_ok=False,
            expected_texts=("non-canonical leading zero", "frozen ceiling D-103"),
            label="non-canonical leading zero <= 103",
        )
        assert "use D-19-frozen-leading-zero.md" not in out, f"contradictory hint in:\n{out}"
        p.unlink()

        # Valid 4-digit decision D-1000-slug.md with omitted optional amends.
        write_decision(
            tree,
            "D-1000-four-digit-slug.md",
            decision_doc(
                decision_id="D-1000",
                title="Four-digit decision",
                status="superseded",
                amends=None,
            ),
        )
        run_check(
            tree,
            expected_ok=True,
            expected_texts=("decisions: passed", "1 sharded", "next free: D-1001"),
            label="valid 4-digit D-1000-slug.md",
        )


def test_filesystem_and_yaml_edge_cases() -> None:
    with tempfile.TemporaryDirectory(prefix="keeper-decisions-fs-yaml-") as tmp:
        tree = make_fixture(tmp)
        decisions_dir = tree / "docs" / "decisions"

        # Directory named like a decision file is explicitly rejected.
        bad_dir = decisions_dir / "D-104-dir.md"
        bad_dir.mkdir()
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-104-dir.md", "subdirectory not allowed"),
            label="directory named D-104-dir.md",
        )
        bad_dir.rmdir()

        # Symlink inside docs/decisions/ is explicitly rejected.
        bad_link = decisions_dir / "D-104-link.md"
        bad_link.symlink_to(decisions_dir / "README.md")
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-104-link.md", "symlink not allowed"),
            label="symlink in docs/decisions/",
        )
        bad_link.unlink()

        # Uppercase .MD extension is validated (not silently skipped on case-insensitive FS).
        upper = write_decision(tree, "D-104-foo.MD", decision_doc(decision_id="D-104"))
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-104-foo.MD", "filename must match"),
            label="uppercase .MD rejected",
        )
        upper.unlink()

        # Non-UTF-8 sharded file emits a clean error without traceback.
        binary = decisions_dir / "D-104-binary.md"
        binary.write_bytes(b"\xff\xfe\x00invalid utf-8")
        out = run_check(
            tree,
            expected_ok=False,
            expected_texts=("docs/decisions/D-104-binary.md: file is not valid UTF-8",),
            label="non-UTF-8 sharded file",
        )
        assert "Traceback" not in out, f"unexpected traceback:\n{out}"
        binary.unlink()

        # YAML edge cases: indented frontmatter delimiters.
        p = write_decision(
            tree,
            "D-104-yaml.md",
            "  ---\nid: D-104\ntitle: \"Indented open\"\ndate: \"2026-12-25\"\nstatus: decided\nstory: \"S1\"\n---\n",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("missing YAML frontmatter",),
            label="indented opening --- rejected",
        )

        p.write_text(
            "---\nid: D-104\ntitle: \"Indented close\"\ndate: \"2026-12-25\"\nstatus: decided\nstory: \"S1\"\n  ---\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("unterminated YAML frontmatter",),
            label="indented closing --- rejected",
        )

        # Trailing `#bar` without preceding whitespace after quoted scalar or flow list.
        p.write_text(
            "---\nid: D-104\ntitle: \"foo\"#bar\ndate: \"2026-12-25\"\nstatus: decided\nstory: \"S1\"\n---\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("unexpected trailing text '#bar'",),
            label="no-space comment after quoted scalar rejected",
        )

        p.write_text(
            "---\nid: D-104\ntitle: \"ok\"\ndate: \"2026-12-25\"\nstatus: decided\nstory: \"S1\"\namends: [\"D-42\"]#bar\n---\n",
            encoding="utf-8",
        )
        run_check(
            tree,
            expected_ok=False,
            expected_texts=("unexpected trailing text '#bar'",),
            label="no-space comment after flow list rejected",
        )

        # Plain scalar containing `: `, trailing `:`, leading YAML indicator, or unquoted null/~.
        for label, bad_line, expected in (
            ("plain scalar colon-space", "title: Foo: bar", "quote the value"),
            ("plain scalar trailing colon", "title: Foo:", "quote the value"),
            ("plain scalar leading indicator |", "title: |", "YAML indicator '|'"),
            ("plain scalar leading indicator {", "title: {a: 1}", "YAML indicator '{'"),
            ("plain scalar unquoted null", "story: null", "YAML null"),
            ("plain scalar unquoted tilde", "story: ~", "YAML null"),
        ):
            base = (
                "---\n"
                "id: D-104\n"
                'title: "Default title"\n'
                'date: "2026-12-25"\n'
                "status: decided\n"
                'story: "S1"\n'
                "---\n"
            )
            key = bad_line.split(":", 1)[0]
            patched = "\n".join(
                bad_line if line.startswith(f"{key}:") else line for line in base.splitlines()
            ) + "\n"
            p.write_text(patched, encoding="utf-8")
            run_check(tree, expected_ok=False, expected_texts=(expected,), label=label)

        # Flow list with comment right after `[` or `,`.
        for label, amends_expr in (
            ("flow list comment after [", "[ # comment]"),
            ("flow list comment after ,", "[D-42, # comment]"),
        ):
            p.write_text(
                decision_doc(decision_id="D-104", amends=amends_expr),
                encoding="utf-8",
            )
            run_check(
                tree,
                expected_ok=False,
                expected_texts=("comment before ']'",),
                label=label,
            )


def main() -> None:
    test_clean_repo()
    test_append_to_frozen_archive()
    test_mutate_or_duplicate_frozen_archive()
    test_duplicate_sharded_id_and_git_merge()
    test_filename_frontmatter_mismatch()
    test_sharded_claims_archived_id()
    test_amends_validation()
    test_frontmatter_and_filename_validation()
    test_filesystem_and_yaml_edge_cases()
    print("decisions self-tests passed")


if __name__ == "__main__":
    main()
