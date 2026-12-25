#!/usr/bin/env python3
"""Guard the frozen docs/decisions.md archive (D-1..D-103) and docs/decisions/*.md shards.

Checks enforced (Python 3 stdlib only):
- docs/decisions.md contains no `## D-<n>` with n > FROZEN_MAX_ID (103), no duplicate archived
  IDs, and preserves the exact frozen heading list (count + SHA-256) and archived body
  (`## D-1` through EOF, SHA-256).
- docs/decisions/ contains no symlinks or subdirectories; every non-hidden regular file other than
  README.md follows `^D-([0-9]{3,4})-([a-z0-9]+(?:-[a-z0-9]+)*)\\.md$` without extra leading zeros,
  carries valid YAML frontmatter with required fields (`id`, `title`, `date`, `status`, `story`)
  and optional `amends` list, matches filename ID to frontmatter `id`, stays strictly above the
  frozen ceiling `D-103`, claims globally unique `D-<n>` IDs across archived and sharded decisions,
  and only cites existing `D-<n>` IDs in `amends`.

Pass `--root <dir>` to validate an alternate repository root (used by unit tests).
"""
from __future__ import annotations

import argparse
from dataclasses import dataclass
import datetime
import hashlib
from pathlib import Path
import re
import sys

FROZEN_MAX_ID = 103
FROZEN_HEADING_COUNT = 101
FROZEN_HEADINGS_SHA256 = "1678f0b307f09f5b06da0dce20dce981023676037262ce1e492cdfebc0d98e3c"
FROZEN_ARCHIVE_BODY_SHA256 = "d956e5aa2bddbb3e3c6464ff2d5dd0037014681faabb80f4703ae585b3b0f359"

ALLOWED_STATUSES = frozenset({"decided", "deferred", "superseded", "amended"})
REQUIRED_FIELDS = ("id", "title", "date", "status", "story")
PLAIN_FORBIDDEN_LEADING = frozenset("{}[],&*!|>%@`")

COMMONMARK_H2_RE = re.compile(r"^ {0,3}##[ \t]+")
ARCHIVED_HEADING_RE = re.compile(r"^ {0,3}##[ \t]+D-([0-9]+)\b")
FILENAME_RE = re.compile(r"^D-([0-9]{3,4})-([a-z0-9]+(?:-[a-z0-9]+)*)\.md$")
DECISION_ID_RE = re.compile(r"^D-([1-9][0-9]*)$")
ISO_DATE_RE = re.compile(r"^[0-9]{4}-[0-9]{2}-[0-9]{2}$")
YAML_KEY_RE = re.compile(r"^([A-Za-z_][A-Za-z0-9_-]*):(.*)$")

_DOUBLE_ESCAPES = {
    '"': '"',
    "\\": "\\",
    "/": "/",
    "b": "\b",
    "f": "\f",
    "n": "\n",
    "r": "\r",
    "t": "\t",
}


@dataclass(frozen=True)
class ParsedDecision:
    rel_path: str
    file_num: int
    claimed_num: int
    frontmatter_num: int | None
    amends: tuple[int, ...]


def _parse_double_quoted(raw: str, start: int) -> tuple[str | None, int, str | None]:
    out: list[str] = []
    i = start + 1
    n = len(raw)
    while i < n:
        ch = raw[i]
        if ch == "\\":
            if i + 1 >= n:
                return None, i, "unterminated escape in double-quoted string"
            nxt = raw[i + 1]
            if nxt in _DOUBLE_ESCAPES:
                out.append(_DOUBLE_ESCAPES[nxt])
                i += 2
            elif nxt == "u" and i + 6 <= n:
                hex_part = raw[i + 2 : i + 6]
                try:
                    out.append(chr(int(hex_part, 16)))
                except ValueError:
                    return None, i, f"invalid unicode escape \\u{hex_part}"
                i += 6
            else:
                return None, i, f"unsupported escape \\{nxt} in double-quoted string"
            continue
        if ch == '"':
            return "".join(out), i + 1, None
        out.append(ch)
        i += 1
    return None, n, "unterminated double-quoted string"


def _parse_single_quoted(raw: str, start: int) -> tuple[str | None, int, str | None]:
    out: list[str] = []
    i = start + 1
    n = len(raw)
    while i < n:
        ch = raw[i]
        if ch == "'":
            if i + 1 < n and raw[i + 1] == "'":
                out.append("'")
                i += 2
                continue
            return "".join(out), i + 1, None
        out.append(ch)
        i += 1
    return None, n, "unterminated single-quoted string"


def _check_trailing(rest: str) -> str | None:
    if rest == "":
        return None
    stripped = rest.lstrip(" \t")
    if stripped == "":
        return None
    if rest[0] in (" ", "\t") and stripped.startswith("#"):
        return None
    return f"unexpected trailing text {rest.strip()!r}"


def _strip_unquoted_comment(text: str) -> str:
    for i, ch in enumerate(text):
        if ch == "#" and (i == 0 or text[i - 1] in (" ", "\t")):
            return text[:i].rstrip(" \t")
    return text.rstrip(" \t")


def _validate_plain_scalar(val: str) -> str | None:
    if not val:
        return None
    if val[0] in PLAIN_FORBIDDEN_LEADING:
        return f"unquoted scalar cannot start with YAML indicator {val[0]!r}; quote the value"
    if ": " in val or ":\t" in val or val.endswith(":"):
        return "unquoted scalar contains mapping separator ':'; quote the value"
    if val == "~" or val.lower() == "null":
        return f"unquoted {val!r} is YAML null; provide a value or quote the string"
    return None


def _parse_scalar(raw: str) -> tuple[str | None, str | None]:
    text = raw.lstrip(" \t")
    if text == "" or text.startswith("#"):
        return "", None
    if text[0] == '"':
        val, end, err = _parse_double_quoted(text, 0)
        if err is not None:
            return None, err
        trail_err = _check_trailing(text[end:])
        if trail_err is not None:
            return None, trail_err
        return val, None
    if text[0] == "'":
        val, end, err = _parse_single_quoted(text, 0)
        if err is not None:
            return None, err
        trail_err = _check_trailing(text[end:])
        if trail_err is not None:
            return None, trail_err
        return val, None
    val = _strip_unquoted_comment(text)
    plain_err = _validate_plain_scalar(val)
    if plain_err is not None:
        return None, plain_err
    return val, None


def _parse_flow_list(raw: str) -> tuple[list[str] | None, str | None]:
    text = raw.lstrip(" \t")
    assert text.startswith("[")
    items: list[str] = []
    i = 1
    n = len(text)
    expect_item = False
    while i < n:
        while i < n and text[i] in (" ", "\t"):
            i += 1
        if i >= n:
            return None, "unterminated inline YAML list (missing ']')"
        if text[i] == "]":
            if expect_item:
                return None, "trailing comma in inline YAML list"
            trail_err = _check_trailing(text[i + 1 :])
            if trail_err is not None:
                return None, trail_err
            return items, None
        if text[i] == ",":
            return None, "empty element in inline YAML list"
        if text[i] in ("[", "{"):
            return None, "nested collections are not allowed in inline YAML list"
        if text[i] == '"':
            val, i, err = _parse_double_quoted(text, i)
            if err is not None:
                return None, err
            assert val is not None
            items.append(val)
        elif text[i] == "'":
            val, i, err = _parse_single_quoted(text, i)
            if err is not None:
                return None, err
            assert val is not None
            items.append(val)
        else:
            start = i
            while i < n and text[i] not in (",", "]"):
                if text[i] == "#" and text[i - 1] in (" ", "\t"):
                    return None, "unterminated inline YAML list (comment before ']')"
                i += 1
            token = text[start:i].strip(" \t")
            if token == "":
                return None, "empty element in inline YAML list"
            plain_err = _validate_plain_scalar(token)
            if plain_err is not None:
                return None, plain_err
            items.append(token)
        while i < n and text[i] in (" ", "\t"):
            i += 1
        if i >= n:
            return None, "unterminated inline YAML list (missing ']')"
        if text[i] == ",":
            expect_item = True
            i += 1
        elif text[i] == "]":
            expect_item = False
        else:
            return None, f"expected ',' or ']' in inline YAML list near {text[i:]!r}"
    return None, "unterminated inline YAML list (missing ']')"


def parse_frontmatter(text: str) -> tuple[dict[str, str | list[str]] | None, list[str]]:
    """Parse a flat YAML frontmatter mapping with scalar and string-list values."""
    if text.startswith("\ufeff"):
        return None, ["UTF-8 BOM is not allowed before YAML frontmatter"]
    lines = text.splitlines()
    if not lines or lines[0].rstrip(" \t") != "---":
        return None, ["missing YAML frontmatter (file must start with column-0 '---')"]

    closing_idx: int | None = None
    for idx in range(1, len(lines)):
        if lines[idx].rstrip(" \t") in ("---", "..."):
            closing_idx = idx
            break
    if closing_idx is None:
        return None, ["unterminated YAML frontmatter (missing column-0 closing '---')"]

    data: dict[str, str | list[str]] = {}
    errors: list[str] = []
    pending_list_key: str | None = None

    for offset, raw_line in enumerate(lines[1:closing_idx], start=2):
        stripped = raw_line.strip(" \t")
        if stripped == "" or stripped.startswith("#"):
            continue

        is_list_item = stripped == "-" or stripped.startswith("- ") or stripped.startswith("-\t")
        if is_list_item:
            if pending_list_key is None:
                errors.append(f"frontmatter line {offset}: unexpected list item")
                continue
            item_val, err = _parse_scalar(stripped[1:])
            if err is not None:
                errors.append(f"frontmatter line {offset}: {err}")
                continue
            if not item_val:
                errors.append(f"frontmatter line {offset}: empty list item")
                continue
            existing = data.get(pending_list_key)
            if not isinstance(existing, list):
                existing = []
                data[pending_list_key] = existing
            existing.append(item_val)
            continue

        if raw_line[0] in (" ", "\t"):
            errors.append(f"frontmatter line {offset}: unexpected indentation")
            continue

        pending_list_key = None
        match = YAML_KEY_RE.match(raw_line)
        if not match:
            errors.append(f"frontmatter line {offset}: expected 'key: value'")
            continue
        key, rest = match.group(1), match.group(2)
        if rest != "" and rest[0] not in (" ", "\t"):
            errors.append(f"frontmatter line {offset}: missing space after ':' for key '{key}'")
            continue
        if key in data:
            errors.append(f"frontmatter line {offset}: duplicate key '{key}'")
            continue

        rest_stripped = rest.lstrip(" \t")
        if rest_stripped == "" or rest_stripped.startswith("#"):
            data[key] = ""
            pending_list_key = key
        elif rest_stripped.startswith("["):
            list_val, err = _parse_flow_list(rest_stripped)
            if err is not None:
                errors.append(f"frontmatter line {offset} ('{key}'): {err}")
            else:
                assert list_val is not None
                data[key] = list_val
        else:
            scalar_val, err = _parse_scalar(rest_stripped)
            if err is not None:
                errors.append(f"frontmatter line {offset} ('{key}'): {err}")
            else:
                assert scalar_val is not None
                data[key] = scalar_val

    return data, errors


def _format_file_list(paths: list[str]) -> str:
    if len(paths) == 2:
        return f"{paths[0]} and {paths[1]}"
    return f"{', '.join(paths[:-1])} and {paths[-1]}"


def _read_utf8(path: Path, rel: str) -> tuple[str | None, str | None]:
    try:
        return path.read_text(encoding="utf-8"), None
    except UnicodeDecodeError as exc:
        return None, f"{rel}: file is not valid UTF-8 ({exc.reason})"
    except OSError as exc:
        return None, f"{rel}: cannot read file ({exc.strerror or exc})"


def check_repo(root: Path) -> tuple[list[str], str]:
    errors: list[str] = []
    archive_path = root / "docs" / "decisions.md"
    decisions_dir = root / "docs" / "decisions"

    archived_id_lines: dict[int, list[int]] = {}
    archived_over_ceiling: list[tuple[int, int]] = []
    h2_headings: list[tuple[int, str]] = []

    if not archive_path.is_file():
        errors.append(f"docs/decisions.md: archive file not found at {archive_path}")
    else:
        archive_text, read_err = _read_utf8(archive_path, "docs/decisions.md")
        if read_err is not None:
            errors.append(read_err)
        else:
            assert archive_text is not None
            for lineno, line in enumerate(archive_text.splitlines(), start=1):
                if not COMMONMARK_H2_RE.match(line):
                    continue
                h2_headings.append((lineno, line))
                match = ARCHIVED_HEADING_RE.match(line)
                if not match:
                    errors.append(
                        f"docs/decisions.md:{lineno}: unexpected H2 heading in frozen archive: {line!r}"
                    )
                    continue
                num = int(match.group(1))
                if num > FROZEN_MAX_ID:
                    archived_over_ceiling.append((lineno, num))
                else:
                    archived_id_lines.setdefault(num, []).append(lineno)

            for num, lines in sorted(archived_id_lines.items()):
                if len(lines) > 1:
                    line_list = ", ".join(str(ln) for ln in lines)
                    errors.append(
                        f"docs/decisions.md: duplicate archived decision id D-{num} (lines {line_list})"
                    )

            heading_payload = (
                ("\n".join(line for _, line in h2_headings) + "\n") if h2_headings else ""
            )
            actual_sha = hashlib.sha256(heading_payload.encode("utf-8")).hexdigest()
            if len(h2_headings) != FROZEN_HEADING_COUNT or actual_sha != FROZEN_HEADINGS_SHA256:
                errors.append(
                    f"docs/decisions.md: frozen archive headings changed "
                    f"(expected {FROZEN_HEADING_COUNT} headings with sha256 {FROZEN_HEADINGS_SHA256}, "
                    f"found {len(h2_headings)} with sha256 {actual_sha}); keep D-1..D-{FROZEN_MAX_ID} "
                    f"unchanged and add D-{FROZEN_MAX_ID + 1}+ under docs/decisions/"
                )

            normalized_archive = archive_text.replace("\r\n", "\n").replace("\r", "\n")
            if normalized_archive.startswith("## D-1 "):
                body_start = 0
            else:
                marker_idx = normalized_archive.find("\n## D-1 ")
                body_start = marker_idx + 1 if marker_idx != -1 else -1
            if body_start == -1:
                errors.append(
                    "docs/decisions.md: frozen archive start heading '## D-1 ' not found"
                )
            else:
                actual_body_sha = hashlib.sha256(
                    normalized_archive[body_start:].encode("utf-8")
                ).hexdigest()
                if actual_body_sha != FROZEN_ARCHIVE_BODY_SHA256:
                    errors.append(
                        f"docs/decisions.md: frozen archive body (D-1..D-{FROZEN_MAX_ID}) changed "
                        f"(expected sha256 {FROZEN_ARCHIVE_BODY_SHA256}, found {actual_body_sha}); "
                        f"keep D-1..D-{FROZEN_MAX_ID} verbatim and add D-{FROZEN_MAX_ID + 1}+ "
                        f"under docs/decisions/"
                    )

    parsed_decisions: list[ParsedDecision] = []
    sharded_seen_nums: set[int] = set()
    sharded_under_ceiling: list[tuple[str, int]] = []

    if not decisions_dir.is_dir():
        errors.append(f"docs/decisions: directory not found at {decisions_dir}")
    else:
        for path in sorted(decisions_dir.iterdir()):
            rel = path.relative_to(root).as_posix()
            if path.is_symlink():
                errors.append(f"{rel}: symlink not allowed in docs/decisions/")
                continue
            if path.is_dir():
                errors.append(
                    f"{rel}: subdirectory not allowed in docs/decisions/; place decision files directly under docs/decisions/"
                )
                continue
            if path.name.startswith("."):
                continue
            if not path.is_file():
                errors.append(f"{rel}: non-regular entry not allowed in docs/decisions/")
                continue
            if path.name == "README.md":
                continue

            match = FILENAME_RE.match(path.name)
            if not match:
                errors.append(
                    f"{rel}: filename must match ^D-([0-9]{{3,4}})-([a-z0-9]+(?:-[a-z0-9]+)*)\\.md$"
                )
                continue

            num_str, slug = match.group(1), match.group(2)
            file_num = int(num_str)
            sharded_seen_nums.add(file_num)
            if num_str != str(file_num):
                if file_num > FROZEN_MAX_ID:
                    errors.append(
                        f"{rel}: non-canonical leading zero in filename; use D-{file_num}-{slug}.md"
                    )
                else:
                    errors.append(f"{rel}: non-canonical leading zero in filename")
            if file_num <= FROZEN_MAX_ID:
                sharded_under_ceiling.append((rel, file_num))

            text, read_err = _read_utf8(path, rel)
            if read_err is not None:
                errors.append(read_err)
                parsed_decisions.append(ParsedDecision(rel, file_num, file_num, None, ()))
                continue
            assert text is not None
            fm, fm_errors = parse_frontmatter(text)
            for err in fm_errors:
                errors.append(f"{rel}: {err}")
            if fm is None:
                parsed_decisions.append(ParsedDecision(rel, file_num, file_num, None, ()))
                continue

            for field in REQUIRED_FIELDS:
                val = fm.get(field)
                if not isinstance(val, str) or val.strip() == "":
                    errors.append(f"{rel}: missing or empty required frontmatter field '{field}'")

            fm_num: int | None = None
            raw_id = fm.get("id")
            if isinstance(raw_id, str) and raw_id.strip() != "":
                id_match = DECISION_ID_RE.match(raw_id)
                if not id_match:
                    errors.append(
                        f"{rel}: invalid frontmatter id {raw_id!r} (expected D-<number>)"
                    )
                else:
                    fm_num = int(id_match.group(1))
                    sharded_seen_nums.add(fm_num)
                    if raw_id != f"D-{file_num}":
                        errors.append(
                            f"{rel}: filename id D-{file_num} does not match frontmatter id {raw_id}"
                        )
                    if fm_num <= FROZEN_MAX_ID and fm_num != file_num:
                        sharded_under_ceiling.append((rel, fm_num))

            raw_date = fm.get("date")
            if isinstance(raw_date, str) and raw_date.strip() != "":
                if not ISO_DATE_RE.match(raw_date):
                    errors.append(
                        f"{rel}: invalid frontmatter date {raw_date!r} (expected YYYY-MM-DD)"
                    )
                else:
                    try:
                        datetime.date.fromisoformat(raw_date)
                    except ValueError:
                        errors.append(
                            f"{rel}: invalid calendar date {raw_date!r} in frontmatter"
                        )

            raw_status = fm.get("status")
            if isinstance(raw_status, str) and raw_status.strip() != "":
                if raw_status not in ALLOWED_STATUSES:
                    allowed = ", ".join(sorted(ALLOWED_STATUSES))
                    errors.append(
                        f"{rel}: invalid frontmatter status {raw_status!r} (expected one of: {allowed})"
                    )

            amends_nums: list[int] = []
            if "amends" in fm:
                raw_amends = fm["amends"]
                if not isinstance(raw_amends, list):
                    errors.append(
                        f"{rel}: frontmatter 'amends' must be a YAML list (e.g. [\"D-42\"] or [])"
                    )
                else:
                    for target in raw_amends:
                        t_match = DECISION_ID_RE.match(target)
                        if not t_match:
                            errors.append(
                                f"{rel}: invalid amends target {target!r} (expected D-<number>)"
                            )
                        else:
                            amends_nums.append(int(t_match.group(1)))

            claimed_num = fm_num if fm_num is not None else file_num
            parsed_decisions.append(
                ParsedDecision(rel, file_num, claimed_num, fm_num, tuple(amends_nums))
            )

    max_id = max([FROZEN_MAX_ID, *archived_id_lines.keys(), *sharded_seen_nums])
    next_free = max_id + 1

    for lineno, num in archived_over_ceiling:
        errors.append(
            f"docs/decisions.md:{lineno}: decision D-{num} exceeds frozen ceiling "
            f"D-{FROZEN_MAX_ID}; add new decisions under docs/decisions/D-NNN-<slug>.md "
            f"instead (next free: D-{next_free})"
        )

    for rel, num in sharded_under_ceiling:
        errors.append(
            f"{rel}: sharded decision D-{num} is at or below frozen ceiling D-{FROZEN_MAX_ID}; "
            f"use a free id >= D-{FROZEN_MAX_ID + 1} (next free: D-{next_free})"
        )

    locations_by_id: dict[int, list[str]] = {}
    for num in sorted(archived_id_lines):
        locations_by_id.setdefault(num, []).append("docs/decisions.md")
    for decision in parsed_decisions:
        locations_by_id.setdefault(decision.claimed_num, []).append(decision.rel_path)

    for num, paths in sorted(locations_by_id.items()):
        if len(paths) > 1:
            errors.append(
                f"duplicate decision id D-{num} in {_format_file_list(paths)} "
                f"(next free: D-{next_free})"
            )

    existing_ids = set(archived_id_lines.keys()) | {
        d.claimed_num for d in parsed_decisions if d.claimed_num > FROZEN_MAX_ID
    }
    for decision in parsed_decisions:
        for target_num in decision.amends:
            if target_num == decision.claimed_num:
                errors.append(
                    f"{decision.rel_path}: decision D-{decision.claimed_num} cannot amend itself"
                )
            elif target_num not in existing_ids:
                errors.append(
                    f"{decision.rel_path}: unknown amends target D-{target_num}"
                )

    summary = (
        f"decisions: passed ({len(archived_id_lines)} archived up to D-{FROZEN_MAX_ID}, "
        f"{len(parsed_decisions)} sharded; next free: D-{next_free})"
    )
    return errors, summary


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Validate frozen docs/decisions.md and sharded docs/decisions/D-NNN-<slug>.md files."
    )
    parser.add_argument(
        "--root",
        type=Path,
        default=Path(__file__).resolve().parents[1],
        help="Repository root directory (defaults to the repo containing this script).",
    )
    args = parser.parse_args(argv)
    errors, summary = check_repo(args.root.resolve())
    if errors:
        for err in errors:
            print(err, file=sys.stderr)
        return 1
    print(summary)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
