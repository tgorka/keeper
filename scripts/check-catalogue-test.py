#!/usr/bin/env python3
"""Self-tests for scripts/check-catalogue.py using isolated tempdir fixtures."""
import copy
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/check-catalogue.py"


def canonical(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"))


def part_sha256(part):
    return hashlib.sha256(canonical(part).encode("utf-8")).hexdigest()


def sha256_bytes(data):
    return hashlib.sha256(data).hexdigest()


ADDED_PART_KEYS = (
    "effect",
    "proposal",
    "wire_forbid",
    "wire_fix",
    "wire_gate",
    "to_proposal",
    "wire_refuse",
    "vectors",
    "input_enums",
)
WIRE_RULE_KEYS = ("wire_forbid", "wire_fix", "wire_gate", "to_proposal", "wire_refuse")


def make_op(op_id, *, effect="read", vector_rel=None, vector_digest=None):
    vectors = {vector_rel: vector_digest} if vector_rel else {}
    return {
        "id": op_id,
        "kind": "query" if effect == "read" else "command",
        "effect": effect,
        "summary": f"summary for {op_id}",
        "scope": "app",
        "proposal": "none",
        "input": {
            "type": "object",
            "properties": {
                "name": {"type": "string"},
                "limit": {"type": "integer"},
            },
            "required": ["name"],
        },
        "output": {
            "type": "object",
            "properties": {
                "ok": {"type": "boolean"},
                "status": {"type": "string", "enum": ["ready", "degraded"]},
            },
            "required": ["ok", "status"],
        },
        "input_enums": {},
        "concise": [],
        "page": None,
        "cli": {"words": [op_id], "positional": []},
        "wire_forbid": [],
        "wire_fix": [],
        "to_proposal": False,
        "wire_gate": bool(vector_rel),
        "wire_refuse": False,
        "vectors": vectors,
    }


def write_module_snapshots(modules_dir: Path, ops):
    modules_dir.mkdir(parents=True, exist_ok=True)
    for stale in modules_dir.glob("*.json"):
        stale.unlink()
    by_mod = {}
    for op in ops:
        mod = op["id"].split(".", 1)[0]
        by_mod.setdefault(mod, []).append(op)
    for mod, mod_ops in sorted(by_mod.items()):
        mod_ops = sorted(mod_ops, key=lambda o: o["id"])
        (modules_dir / f"{mod}.json").write_text(
            json.dumps({"module": mod, "operations": mod_ops}, indent=2) + "\n",
            encoding="utf-8",
        )


def load_real_catalogue():
    ops = []
    for path in sorted((ROOT / "catalogue/modules").glob("*.json")):
        ops.extend(json.loads(path.read_text(encoding="utf-8")).get("operations", []))
    ops.sort(key=lambda o: o["id"])
    return {"operations": ops}


def run_check(root, base, expected_ok, expected_text=None, label=""):
    env = dict(os.environ, KEEPER_CATALOGUE_ROOT=str(root))
    if base is not None:
        env["KEEPER_CATALOGUE_BASE"] = str(base)
    else:
        env.pop("KEEPER_CATALOGUE_BASE", None)
    result = subprocess.run(
        [sys.executable, str(SCRIPT)],
        env=env,
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
    )
    if expected_ok:
        assert result.returncode == 0, f"{label} failed unexpectedly:\n{result.stdout}"
    else:
        assert result.returncode != 0, f"{label} passed unexpectedly:\n{result.stdout}"
    if expected_text is not None:
        assert expected_text in result.stdout, f"{label} missing {expected_text!r} in:\n{result.stdout}"
    return result.stdout


def main():
    with tempfile.TemporaryDirectory(prefix="keeper-catalogue-test-") as temporary:
        root = Path(temporary) / "repo"
        catalogue = root / "catalogue"
        vectors_dir = root / "vectors"
        catalogue.mkdir(parents=True)
        vectors_dir.mkdir(parents=True)

        vec_rel = "vectors/gate.json"
        vec_bytes = b'{"cases": [1]}\n'
        (root / vec_rel).write_bytes(vec_bytes)
        vec_digest = sha256_bytes(vec_bytes)

        base_ops = [
            make_op("app.alpha", effect="read"),
            make_op("graph.apply", effect="write", vector_rel=vec_rel, vector_digest=vec_digest),
        ]
        base_doc = {"operations": base_ops}
        base_path = Path(temporary) / "base-snapshot.json"
        base_path.write_text(json.dumps(base_doc, indent=2), encoding="utf-8")

        def write_state(ops, breaking="", classification=""):
            write_module_snapshots(catalogue / "modules", ops)
            (catalogue / "breaking.toml").write_text(breaking, encoding="utf-8")
            (catalogue / "classification.toml").write_text(classification, encoding="utf-8")

        # 1. Unmutated fixture passes.
        write_state(copy.deepcopy(base_ops))
        run_check(root, base_path, True, "catalogue compatibility and classification passed (2 operations)", "unmutated baseline")

        # 2. Removing an op fails naming the op.
        ops = [copy.deepcopy(base_ops[1])]
        write_state(ops)
        run_check(root, base_path, False, "app.alpha", "removed op RED")

        # 3. Removal named in breaking.toml passes.
        breaking = (
            '[[breaking]]\n'
            'id = "app.alpha"\n'
            'change = "removed"\n'
            'reason = "retired in fixture"\n'
        )
        write_state(ops, breaking=breaking)
        run_check(root, base_path, True, "passed (1 operations)", "removed op excused GREEN")

        # 4. Removing an output field fails naming the op.
        ops = copy.deepcopy(base_ops)
        del ops[0]["output"]["properties"]["ok"]
        write_state(ops)
        run_check(root, base_path, False, "app.alpha", "removed output field RED")

        # 5. Retyping an input field fails naming the op.
        ops = copy.deepcopy(base_ops)
        ops[0]["input"]["properties"]["limit"]["type"] = "string"
        write_state(ops)
        run_check(root, base_path, False, "app.alpha", "retyped input field RED")

        # 6. Adding a required input field fails naming the op.
        ops = copy.deepcopy(base_ops)
        ops[0]["input"]["required"].append("limit")
        write_state(ops)
        run_check(root, base_path, False, "app.alpha", "newly required input field RED")

        # 7. Adding a read op without a classification line fails; with the line passes.
        added = make_op("app.beta", effect="read")
        ops = copy.deepcopy(base_ops) + [added]
        write_state(ops)
        run_check(root, base_path, False, "app.beta", "added read op unclassified RED")

        added_part = {k: added[k] for k in ADDED_PART_KEYS}
        cls = (
            '[[classified]]\n'
            'id = "app.beta"\n'
            'change = "added"\n'
            'reviewer = "alice"\n'
            'reason = "read-only metadata"\n'
            f'sha256 = "{part_sha256(added_part)}"\n'
        )
        write_state(ops, classification=cls)
        run_check(root, base_path, True, "passed (3 operations)", "added read op classified GREEN")

        # 7b. A2UI/AD-8: a write that becomes `present` is a less strict
        # effect; it fails unless breaking.toml excuses it, and the excused
        # change still needs its `class` classification.
        ops = copy.deepcopy(base_ops)
        ops[1]["effect"] = "present"
        write_state(ops)
        run_check(
            root, base_path, False, "graph.apply: effect became less strict write -> present",
            "write downgraded to present RED",
        )
        excuse = (
            '[[breaking]]\n'
            'id = "graph.apply"\n'
            'change = "effect"\n'
            'reason = "surface display only, ruled in fixture"\n'
        )
        write_state(ops, breaking=excuse)
        out = run_check(
            root, base_path, False, "graph.apply: missing classification for change='class'",
            "write downgraded to present excused, unclassified RED",
        )
        assert "effect became less strict" not in out, out
        cls = (
            '[[classified]]\n'
            'id = "graph.apply"\n'
            'change = "class"\n'
            'reviewer = "alice"\n'
            'reason = "surface display only"\n'
            f'sha256 = "{part_sha256("present")}"\n'
        )
        write_state(ops, breaking=excuse, classification=cls)
        run_check(root, base_path, True, "passed (2 operations)", "write downgraded to present excused GREEN")

        # 7c. `present` ranks below `write` and above `read`: a read that
        # becomes present is stricter and needs only its classification.
        ops = copy.deepcopy(base_ops)
        ops[0]["effect"] = "present"
        cls = (
            '[[classified]]\n'
            'id = "app.alpha"\n'
            'change = "class"\n'
            'reviewer = "alice"\n'
            'reason = "now draws a surface"\n'
            f'sha256 = "{part_sha256("present")}"\n'
        )
        write_state(ops, classification=cls)
        run_check(root, base_path, True, "passed (2 operations)", "read raised to present GREEN")

        # 7d. An added `present` operation needs its classification line, as
        # an added read or write does; an added `decide` one does not.
        added = make_op("a2ui.state_patch", effect="present")
        ops = copy.deepcopy(base_ops) + [added]
        write_state(ops)
        run_check(root, base_path, False, "a2ui.state_patch: missing classification for change='added'",
                  "added present op unclassified RED")
        added_part = {k: added[k] for k in ADDED_PART_KEYS}
        cls = (
            '[[classified]]\n'
            'id = "a2ui.state_patch"\n'
            'change = "added"\n'
            'reviewer = "alice"\n'
            'reason = "surface display"\n'
            f'sha256 = "{part_sha256(added_part)}"\n'
        )
        write_state(ops, classification=cls)
        run_check(root, base_path, True, "passed (3 operations)", "added present op classified GREEN")
        ops = copy.deepcopy(base_ops) + [make_op("a2ui.action_emit", effect="decide")]
        write_state(ops)
        run_check(root, base_path, True, "passed (3 operations)", "added decide op GREEN")

        # 7e. A `present` operation that becomes `read` is less strict too.
        present_base = Path(temporary) / "present-base.json"
        present_ops = copy.deepcopy(base_ops)
        present_ops[0]["effect"] = "present"
        present_base.write_text(json.dumps({"operations": present_ops}), encoding="utf-8")
        write_state(copy.deepcopy(base_ops))
        run_check(
            root, present_base, False, "app.alpha: effect became less strict present -> read",
            "present lowered to read RED",
        )

        # 8. Changing wire_forbid without a classification line fails.
        ops = copy.deepcopy(base_ops)
        ops[1]["wire_forbid"] = ["/secret"]
        write_state(ops)
        run_check(root, base_path, False, "graph.apply", "wire_forbid unclassified RED")

        # 8b. wire_refuse is a wire rule: removing or adding one without a
        # wire_rules line fails; with the line passes; a base written before
        # the key existed reads as no refusal.
        refuse_ops = copy.deepcopy(base_ops)
        refuse_ops[1]["wire_refuse"] = True
        refuse_base = Path(temporary) / "refuse-base.json"
        refuse_base.write_text(json.dumps({"operations": refuse_ops}), encoding="utf-8")
        write_state(copy.deepcopy(base_ops))
        run_check(
            root, refuse_base, False, "graph.apply: missing classification for change='wire_rules'",
            "wire_refuse removed unclassified RED",
        )
        rules = {k: base_ops[1][k] for k in WIRE_RULE_KEYS}
        cls = (
            '[[classified]]\n'
            'id = "graph.apply"\n'
            'change = "wire_rules"\n'
            'reviewer = "alice"\n'
            'reason = "root guard retired"\n'
            f'sha256 = "{part_sha256(rules)}"\n'
        )
        write_state(copy.deepcopy(base_ops), classification=cls)
        run_check(root, refuse_base, True, "passed (2 operations)", "wire_refuse removed classified GREEN")
        write_state(copy.deepcopy(refuse_ops))
        run_check(
            root, base_path, False, "graph.apply: missing classification for change='wire_rules'",
            "wire_refuse added unclassified RED",
        )
        legacy_ops = copy.deepcopy(base_ops)
        for op in legacy_ops:
            del op["wire_refuse"]
        legacy_base = Path(temporary) / "legacy-base.json"
        legacy_base.write_text(json.dumps({"operations": legacy_ops}), encoding="utf-8")
        write_state(copy.deepcopy(base_ops))
        run_check(root, legacy_base, True, "passed (2 operations)", "base without wire_refuse GREEN")

        # 9. Changing a wire_gate vectors file (and its digest) without a line fails.
        new_vec_bytes = b'{"cases": [1, 2]}\n'
        (root / vec_rel).write_bytes(new_vec_bytes)
        new_vec_digest = sha256_bytes(new_vec_bytes)
        ops = copy.deepcopy(base_ops)
        ops[1]["vectors"][vec_rel] = new_vec_digest
        write_state(ops)
        run_check(root, base_path, False, "graph.apply", "vectors digest unclassified RED")

        # Restore original vector bytes for the no-base check.
        (root / vec_rel).write_bytes(vec_bytes)

        # 10. No base snapshot (KEEPER_CATALOGUE_BASE=none) passes with XR-6 sentence.
        # With no base, every read/write op needs an 'added' classification entry.
        all_cls = []
        for op in base_ops:
            part = {k: op[k] for k in ADDED_PART_KEYS}
            all_cls.append(
                '[[classified]]\n'
                f'id = "{op["id"]}"\n'
                'change = "added"\n'
                'reviewer = "alice"\n'
                'reason = "initial catalogue"\n'
                f'sha256 = "{part_sha256(part)}"\n'
            )
        write_state(copy.deepcopy(base_ops), classification="\n".join(all_cls))
        run_check(
            root,
            "none",
            True,
            "compatibility check passes (XR-6)",
            "no base snapshot XR-6 GREEN",
        )

        # 11. oneOf branches are paired by their `op` const and checked inside.
        def change_op(op_id):
            op = make_op(op_id, effect="write")
            op["input"] = {
                "type": "object",
                "properties": {
                    "ops": {
                        "type": "array",
                        "items": {
                            "oneOf": [
                                {
                                    "type": "object",
                                    "properties": {"op": {"const": "create_node"}, "title": {"type": "string"}},
                                    "required": ["op", "title"],
                                },
                                {
                                    "type": "object",
                                    "properties": {
                                        "op": {"const": "add_tag"},
                                        "expected_revision": {"type": ["null", "string"]},
                                    },
                                    "required": ["op"],
                                },
                            ]
                        },
                    }
                },
                "required": ["ops"],
            }
            return op

        one_base = Path(temporary) / "oneof-base.json"
        one_base.write_text(json.dumps({"operations": [change_op("graph.enqueue")]}), encoding="utf-8")

        def one_of(mutate):
            op = change_op("graph.enqueue")
            mutate(op["input"]["properties"]["ops"]["items"]["oneOf"])
            write_state([op])

        one_of(lambda branches: None)
        run_check(root, one_base, True, "passed (1 operations)", "oneOf unmutated GREEN")
        one_of(lambda branches: branches.reverse())
        run_check(root, one_base, True, "passed (1 operations)", "oneOf reordered GREEN")
        one_of(lambda branches: branches[0]["properties"]["title"].update(type="integer"))
        run_check(root, one_base, False, 'oneOf[op="create_node"]/title type changed', "oneOf retyped field RED")
        one_of(lambda branches: branches[1]["required"].append("expected_revision"))
        run_check(root, one_base, False, 'oneOf[op="add_tag"]/expected_revision', "oneOf newly required RED")
        one_of(lambda branches: branches[1]["properties"]["expected_revision"].update(type="string"))
        run_check(root, one_base, False, "type changed", "oneOf narrowed nullable RED")
        # The same constant without the type beside it is the same; a text
        # narrowed to one is not, and neither is another constant.
        typed = change_op("graph.enqueue")
        branch = typed["input"]["properties"]["ops"]["items"]["oneOf"][0]
        branch["properties"]["title"] = {"const": "x", "type": "string"}
        typed_base = Path(temporary) / "typed-base.json"
        typed_base.write_text(json.dumps({"operations": [typed]}), encoding="utf-8")
        one_of(lambda branches: branches[0]["properties"].update(title={"const": "x"}))
        run_check(root, typed_base, True, "passed (1 operations)", "constant without its type GREEN")
        run_check(root, one_base, False, "title type changed", "field narrowed to a constant RED")
        one_of(lambda branches: branches[0]["properties"].update(title={"const": "y"}))
        run_check(root, typed_base, False, "title type changed", "another constant RED")
        one_of(lambda branches: branches.pop(1))
        run_check(root, one_base, False, 'input variant removed: /ops/-/oneOf[op="add_tag"]', "oneOf variant removed RED")

        # 12. The real catalogue: its own sharded snapshot as base passes; retyping a
        # change op's field or removing a graph op's output member fails.
        real = load_real_catalogue()
        real_root = Path(temporary) / "real"
        (real_root / "catalogue").mkdir(parents=True)
        for rel in {rel for op in real["operations"] for rel in (op.get("vectors") or {})}:
            (real_root / rel).parent.mkdir(parents=True, exist_ok=True)
            (real_root / rel).write_bytes((ROOT / rel).read_bytes())
        real_base = Path(temporary) / "real-base-modules"
        write_module_snapshots(real_base, real["operations"])

        def real_state(mutate):
            doc = copy.deepcopy(real)
            ops = {op["id"]: op for op in doc["operations"]}
            mutate(ops)
            write_module_snapshots(real_root / "catalogue/modules", list(ops.values()))

        def change_branch(op, name):
            props = op["input"]["properties"]
            items = props.get("change", {}).get("properties", props)["ops"]["items"]
            return next(b for b in items["oneOf"] if b["properties"]["op"].get("const") == name)

        real_state(lambda ops: None)
        run_check(real_root, real_base, True, "catalogue compatibility and classification passed", "real unmutated GREEN")
        real_state(lambda ops: change_branch(ops["graph.apply"], "create_node")["properties"]["title"].update(type="integer"))
        run_check(real_root, real_base, False, 'graph.apply: input property /ops/-/oneOf[op="create_node"]/title type changed', "real retyped op field RED")
        real_state(lambda ops: change_branch(ops["graph.propose"], "add_tag")["required"].append("surprise"))
        run_check(real_root, real_base, False, 'graph.propose: input property newly required: /change/ops/-/oneOf[op="add_tag"]/surprise', "real newly required op field RED")
        real_state(lambda ops: ops["graph.history"]["output"]["properties"].pop("page"))
        run_check(real_root, real_base, False, "graph.history: output property removed: /page", "real removed output member RED")
        real_state(lambda ops: ops["graph.apply"]["output"]["properties"].pop("outcome"))
        run_check(real_root, real_base, False, "graph.apply: output property removed: /outcome", "real removed apply outcome RED")

        # 13. The base from git: no tag, a tag before the catalogue, a legacy tag
        # with `catalogue/snapshot.json` (E01-REQ-07 fallback), a sharded tag with
        # `catalogue/modules/*.json`, missing objects, and a run outside a repository.
        def clean_git_env(ceiling_dir, base_env=None):
            env = {k: v for k, v in (os.environ if base_env is None else base_env).items() if not k.startswith("GIT_")}
            env["GIT_CEILING_DIRECTORIES"] = str(ceiling_dir)
            env["GIT_CONFIG_GLOBAL"] = os.devnull
            env["GIT_CONFIG_SYSTEM"] = os.devnull
            env["GIT_CONFIG_NOSYSTEM"] = "1"
            return env

        repo = Path(temporary) / "git-repo"
        repo.mkdir()
        git_env = clean_git_env(temporary)

        def git(*args):
            subprocess.run(
                ["git", "-C", str(repo), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                 "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args],
                check=True, capture_output=True, env=git_env,
            )

        def run_git_check(expected_ok, expected_text, label):
            env = dict(git_env, KEEPER_CATALOGUE_ROOT=str(repo))
            env.pop("KEEPER_CATALOGUE_BASE", None)
            result = subprocess.run(
                [sys.executable, str(SCRIPT)], env=env, text=True,
                stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )
            assert (result.returncode == 0) == expected_ok, f"{label}: rc {result.returncode}\n{result.stdout}"
            assert expected_text in result.stdout, f"{label} missing {expected_text!r} in:\n{result.stdout}"

        (repo / "catalogue").mkdir()
        (repo / "vectors").mkdir()
        (repo / vec_rel).write_bytes(vec_bytes)
        (repo / "catalogue/classification.toml").write_text("\n".join(all_cls), encoding="utf-8")
        (repo / "README").write_text("x\n", encoding="utf-8")
        # Outside a repository: git itself fails, so the check fails.
        write_module_snapshots(repo / "catalogue/modules", copy.deepcopy(base_ops))
        run_git_check(False, "git tag --list v* --sort=-v:refname failed", "outside a repository RED")
        git("init", "-q")
        git("add", "README")
        git("commit", "-q", "-m", "before the catalogue")
        run_git_check(True, "no catalogue snapshot at (no v* tag)", "no tag GREEN")
        git("tag", "v0.1.0")
        run_git_check(True, "no catalogue snapshot at v0.1.0", "tag before the catalogue GREEN")

        # Legacy tag v0.2.0 carrying `catalogue/snapshot.json` only (working tree has `catalogue/modules/`).
        (repo / "catalogue/snapshot.json").write_text(json.dumps(base_doc), encoding="utf-8")
        git("add", "catalogue/snapshot.json", "catalogue/classification.toml", "vectors")
        git("commit", "-q", "-m", "legacy snapshot catalogue")
        git("tag", "v0.2.0")
        (repo / "catalogue/snapshot.json").unlink()
        write_module_snapshots(repo / "catalogue/modules", copy.deepcopy(base_ops))
        run_git_check(True, "catalogue compatibility and classification passed", "legacy tag v0.2.0 GREEN")
        mutated = copy.deepcopy(base_ops)
        del mutated[0]["output"]["properties"]["status"]
        write_module_snapshots(repo / "catalogue/modules", mutated)
        run_git_check(False, "app.alpha: output property removed: /status", "legacy tag breaking diff RED")

        # Sharded tag v0.3.0 carrying `catalogue/modules/*.json` (and no legacy snapshot.json).
        write_module_snapshots(repo / "catalogue/modules", copy.deepcopy(base_ops))
        git("rm", "-q", "catalogue/snapshot.json")
        git("add", "catalogue/modules")
        git("commit", "-q", "-m", "sharded modules catalogue")
        git("tag", "v0.3.0")
        run_git_check(True, "catalogue compatibility and classification passed", "sharded tag v0.3.0 GREEN")
        write_module_snapshots(repo / "catalogue/modules", mutated)
        run_git_check(False, "app.alpha: output property removed: /status", "sharded tag breaking diff RED")
        sharded_blob = subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "v0.3.0:catalogue/modules/app.json"],
            check=True, capture_output=True, text=True, env=git_env,
        ).stdout.strip()
        (repo / ".git/objects" / sharded_blob[:2] / sharded_blob[2:]).unlink()
        run_git_check(False, "git show v0.3.0:catalogue/modules/app.json failed", "sharded missing object RED")

        # Remove v0.3.0 so v0.2.0 (legacy) is latest again and verify missing legacy blob fails loudly.
        git("tag", "-d", "v0.3.0")
        legacy_blob = subprocess.run(
            ["git", "-C", str(repo), "rev-parse", "v0.2.0:catalogue/snapshot.json"],
            check=True, capture_output=True, text=True, env=git_env,
        ).stdout.strip()
        (repo / ".git/objects" / legacy_blob[:2] / legacy_blob[2:]).unlink()
        run_git_check(False, "git show v0.2.0:catalogue/snapshot.json failed", "legacy missing object RED")

        # 14. Malformed per-module snapshot validation (prefix mismatch, missing/mismatched
        # "module" field, dotless op id, duplicate op id).
        bad_root = Path(temporary) / "malformed"
        bad_mods = bad_root / "catalogue/modules"
        bad_mods.mkdir(parents=True)
        (bad_root / "vectors").mkdir()
        (bad_root / vec_rel).write_bytes(vec_bytes)

        def reset_bad():
            write_module_snapshots(bad_mods, copy.deepcopy(base_ops))

        # 14a. `rooms.*` op inside `files.json` rejected.
        reset_bad()
        (bad_mods / "files.json").write_text(
            json.dumps({"module": "files", "operations": [make_op("rooms.list")]}),
            encoding="utf-8",
        )
        run_check(bad_root, base_path, False, "operation 'rooms.list' does not belong to 'files'", "wrong module prefix RED")

        # 14b. Missing `"module"` field rejected.
        reset_bad()
        (bad_mods / "app.json").write_text(
            json.dumps({"operations": [copy.deepcopy(base_ops[0])]}),
            encoding="utf-8",
        )
        run_check(bad_root, base_path, False, "module=None, expected 'app'", "missing module field RED")

        # 14c. Mismatched `"module"` field rejected.
        reset_bad()
        (bad_mods / "app.json").write_text(
            json.dumps({"module": "wrong", "operations": [copy.deepcopy(base_ops[0])]}),
            encoding="utf-8",
        )
        run_check(bad_root, base_path, False, "module='wrong', expected 'app'", "mismatched module field RED")

        # 14d. Dotless op id matching filename stem rejected.
        reset_bad()
        (bad_mods / "app.json").write_text(
            json.dumps({"module": "app", "operations": [make_op("app")]}),
            encoding="utf-8",
        )
        run_check(bad_root, base_path, False, "operation 'app' has no module prefix", "dotless op id RED")

        # 14e. Duplicate op id rejected.
        reset_bad()
        dup = copy.deepcopy(base_ops[0])
        (bad_mods / "app.json").write_text(
            json.dumps({"module": "app", "operations": [dup, copy.deepcopy(dup)]}),
            encoding="utf-8",
        )
        run_check(bad_root, base_path, False, "duplicate operation id 'app.alpha'", "duplicate op id RED")

        # 15. Inherited GIT_* variables (such as GIT_DIR exported by a worktree git hook)
        # must be stripped so throwaway git fixtures never touch the caller repository.
        canary = Path(temporary) / "canary-repo"
        scratch = Path(temporary) / "scratch-repo"
        canary.mkdir()
        scratch.mkdir()

        def run_git_in(target, env, *args):
            return subprocess.run(
                ["git", "-C", str(target), "-c", "user.name=t", "-c", "user.email=t@example.invalid",
                 "-c", "commit.gpgsign=false", "-c", "tag.gpgsign=false", *args],
                check=True, capture_output=True, text=True, env=env,
            ).stdout.strip()

        safe_env = clean_git_env(temporary)
        run_git_in(canary, safe_env, "init", "-q", "-b", "main")
        (canary / "README").write_text("canary\n", encoding="utf-8")
        run_git_in(canary, safe_env, "add", "README")
        run_git_in(canary, safe_env, "commit", "-q", "-m", "canary base")
        canary_head = run_git_in(canary, safe_env, "rev-parse", "HEAD")

        polluted_env = dict(
            os.environ,
            GIT_DIR=str(canary / ".git"),
            GIT_WORK_TREE=str(canary),
            GIT_INDEX_FILE=str(canary / ".git" / "index"),
        )
        isolated_env = clean_git_env(temporary, polluted_env)
        assert "GIT_DIR" not in isolated_env
        assert "GIT_WORK_TREE" not in isolated_env
        assert "GIT_INDEX_FILE" not in isolated_env

        run_git_in(scratch, isolated_env, "init", "-q", "-b", "main")
        (scratch / "probe").write_text("scratch\n", encoding="utf-8")
        run_git_in(scratch, isolated_env, "add", "probe")
        run_git_in(scratch, isolated_env, "commit", "-q", "-m", "scratch base")
        run_git_in(scratch, isolated_env, "tag", "v0.9.9")

        assert run_git_in(canary, safe_env, "config", "--get", "core.bare") == "false"
        assert run_git_in(canary, safe_env, "rev-parse", "HEAD") == canary_head
        assert run_git_in(canary, safe_env, "tag", "--list") == ""

    print("catalogue self-tests passed")


if __name__ == "__main__":
    main()
