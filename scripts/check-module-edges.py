#!/usr/bin/env python3
"""Enforce workspace module roles and crate boundary rules over a single cargo metadata pass.

Usage:
  python3 scripts/check-module-edges.py                # module dependency roles only
  python3 scripts/check-module-edges.py --all          # module roles + all crate boundary rules
  python3 scripts/check-module-edges.py --rule <name>  # one or more named rules
  python3 scripts/check-module-edges.py --list-rules   # print declared boundary rule names

Module roles:
  Declare every member in scripts/module-roles.json. Contracts and provider isolation use
  resolved transitive trees; implementation and leaf rules constrain direct first-party edges,
  and neither may reach a legacy or another implementation crate through any path (DF/AD-2:
  keeper-files links no keeper-sync or keeper-core). All targets and features count.
  Composition roots alone may reach providers; a provider may reach itself but not another
  provider. A `leaf` (keeper-logfile, G12) has no first-party dependency at all.

Crate boundary rules:
  Every declarative rule in BOUNDARY_RULES runs against one `cargo metadata --format-version 1
  --all-features` pass first. When the unified superset graph already proves zero forbidden
  crates are reachable, the rule passes immediately in memory without spawning `cargo tree`.
  Only when a candidate violation exists in the superset (e.g. target-gated desktop crates on
  Android/iOS, or workspace feature unification) or a target-specific `required` dependency
  must be confirmed does the checker run a cached `--filter-platform` metadata pass or exact
  `cargo tree` query to eliminate false positives.

KEEPER_MODULE_MANIFEST / KEEPER_MODULE_ROLES select isolated acceptance fixtures.
Cargo diagnostics pass through and a failed command can never print 'passed'.
"""
from __future__ import annotations

import argparse
from collections import deque
from dataclasses import dataclass
import json
import os
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[1]
KINDS = frozenset({
    "contract", "composition-root", "legacy", "port", "provider",
    "implementation", "path-leaf", "folder-leaf", "leaf", "runtime", "transport", "adapter",
})
DIRECT_EDGE_ROLES = frozenset({
    "implementation", "path-leaf", "folder-leaf", "leaf",
    "runtime", "transport", "adapter",
})
FIRST_PARTY_RE = re.compile(r"^keeper(-|$)")
TREE_LINE_RE = re.compile(r"^(\S+) v\S+")
NON_WASM_TARGET_CFG = 'cfg(not(all(target_family = "wasm", target_os = "unknown")))'


@dataclass(frozen=True)
class BoundaryCheck:
    # Whom it holds for: these, or with `every_member_but` all others.
    packages: tuple[str, ...] = ()
    every_member_but: frozenset[str] | None = None
    edges: str = "normal,build"
    all_features: bool = False
    targets: tuple[str, ...] = ("all",)
    forbidden: str | None = None
    allowed_first_party: frozenset[str] | None = None
    required: tuple[str, ...] = ()
    exclude_root: bool = False
    detail: str = "violates crate boundary"


@dataclass(frozen=True)
class SingletonCheck:
    crate: str
    edges: str = "normal,build"
    expected_count: int = 1
    detail: str = "unexpected version count"


RuleSpec = tuple[BoundaryCheck, ...] | SingletonCheck

CORE_CRATES = (
    "keeper-core", "keeper-notes", "keeper-agents", "keeper-recordings",
    "keeper-sessions", "keeper-document", "keeper-oidc", "keeper-telemetry",
    "keeper-hq-client", "keeper-recorder",
)

BOUNDARY_RULES: dict[str, RuleSpec] = {
    "core-tauri-free": (
        BoundaryCheck(
            packages=CORE_CRATES,
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=r"tauri(-[a-z]+)*",
            detail="links tauri",
        ),
    ),
    "core-matrix-free": (
        BoundaryCheck(
            packages=(
                *CORE_CRATES,
                "keeper-agent", "keeper-core-adapter", "keeper-cli",
                "keeper-daemon", "keeperd",
            ),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=r"keeper-matrix|matrix-sdk(-[a-z0-9-]+)*|ruma(-[a-z0-9-]+)*|vodozemac",
            detail="links keeper-matrix or a Matrix SDK crate",
        ),
    ),
    "core-modular-free": (
        BoundaryCheck(
            packages=("keeper-core",),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=(
                r"keeper-recordings|keeper-sessions|keeper-hq-client|keeper-oidc|"
                r"keeper-document|keeper-telemetry|keeper-recorder|keeper-accounts|"
                r"keeper-files|keeper-settings|keeper-jobs(-api)?|keeper-kce|image|"
                r"mime_guess|openidconnect|oauth2-reqwest|qrcode|zip|quick-xml|"
                r"flate2|prost|chacha20poly1305|tracing-subscriber"
            ),
            detail="links a modularized or forbidden crate",
        ),
    ),
    "core-sync-free": (
        BoundaryCheck(
            packages=CORE_CRATES,
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=r"gix|gix-[a-z-]+|keeper-sync",
            detail="links gix or keeper-sync",
        ),
    ),
    "notes-lean": (
        BoundaryCheck(
            packages=("keeper-notes",),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            allowed_first_party=frozenset({
                "keeper-notes", "keeper-graph-protocol", "keeper-files-api",
                "keeper-ported", "keeper-accounts-api", "keeper-paths",
            }),
            forbidden=(
                r"tauri(-[a-z0-9-]+)*|tokio(-[a-z0-9-]+)*|reqwest|"
                r"matrix-sdk(-[a-z0-9-]+)*|ruma(-[a-z0-9-]+)*|vodozemac|"
                r"gix(-[a-z0-9-]+)*|openidconnect|prost|zip|quick-xml|chacha20poly1305"
            ),
            detail="links a crate outside keeper-notes' lean boundary",
        ),
    ),
    "agents-lean": (
        BoundaryCheck(
            packages=("keeper-agents",),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            allowed_first_party=frozenset({
                "keeper-agents", "keeper-notes", "keeper-llm", "keeper-graph-protocol",
                "keeper-files-api", "keeper-ported", "keeper-accounts-api", "keeper-paths",
            }),
            forbidden=(
                r"keeper-core|rusqlite|libsqlite3-sys|blake3|tauri(-[a-z0-9-]+)*|"
                r"matrix-sdk(-[a-z0-9-]+)*|ruma(-[a-z0-9-]+)*|vodozemac|"
                r"gix(-[a-z0-9-]+)*|keeper-sync|openidconnect|prost|zip|quick-xml|"
                r"chacha20poly1305|image|tracing-subscriber|flate2|qrcode|mime_guess"
            ),
            detail="links a crate outside keeper-agents' lean boundary",
        ),
    ),
    "ported-pure": (
        BoundaryCheck(
            packages=("keeper-ported",),
            edges="normal,build",
            all_features=False,
            targets=("host",),
            forbidden=(
                r"keeper-core|keeper-notes|keeper-agents|keeper-recordings|"
                r"keeper-sessions|keeper-sync|keeper-agent|tauri(-[a-z]+)*|"
                r"reqwest|hyper|tokio|matrix-sdk(-[a-z]+)*|syncular-[a-z0-9-]+|"
                r"gix(-[a-z-]+)*"
            ),
            detail="links an impure dependency",
        ),
    ),
    "paths-pure": (
        BoundaryCheck(
            packages=("keeper-paths",),
            edges="normal,build",
            all_features=False,
            targets=("host",),
            exclude_root=True,
            forbidden=r"keeper(-[^ ]+)?|gix[^ ]*|tokio|rusqlite|matrix-sdk[^ ]*|tauri[^ ]*",
            detail="links a forbidden dependency",
        ),
    ),
    "llm-lean": (
        BoundaryCheck(
            packages=("keeper-llm",),
            edges="normal,build",
            all_features=False,
            targets=("host",),
            forbidden=(
                r"keeper-core|keeper-sync|keeper-ported|matrix-sdk(-[a-z]+)*|"
                r"rusqlite|syncular-[a-z0-9-]+|gix(-[a-z-]+)*|tauri(-[a-z]+)*"
            ),
            detail="links a forbidden crate",
        ),
    ),
    "agent-tauri-free": (
        BoundaryCheck(
            packages=("keeper-agent",),
            edges="normal,build",
            all_features=False,
            targets=("host",),
            forbidden=r"tauri(-[a-z]+)*|wry|tao|gtk|glib-sys|webkit2gtk[a-z0-9-]*",
            detail="links a tauri or desktop UI crate",
        ),
    ),
    "nse-lean": (
        BoundaryCheck(
            packages=("keeper-nse",),
            edges="normal,build",
            all_features=False,
            targets=("all",),
            forbidden=(
                r"tauri(-[a-z]+)*|wry|tao|gtk|glib-sys|webkit2gtk[a-z0-9-]*|keeper|"
                r"keeper-recordings|keeper-sessions|keeper-matrix|keeper-agent|"
                r"keeper-sync|keeper-document|keeper-telemetry|keeper-recorder|"
                r"gstreamer(-sys)?|matrix-sdk(-[a-z0-9-]+)*|ruma(-[a-z0-9-]+)*|"
                r"vodozemac|opentelemetry|opentelemetry_sdk|opentelemetry-otlp|"
                r"tracing-opentelemetry|posthog-rs|prost|zip|quick-xml|"
                r"chacha20poly1305|tracing-subscriber"
            ),
            detail="links a crate outside keeper-nse's lean boundary",
        ),
    ),
    "graph-protocol-lean": (
        BoundaryCheck(
            packages=("keeper-graph-protocol",),
            edges="normal,build",
            all_features=False,
            targets=("all",),
            forbidden=(
                r"keeper|keeper-(core|notes|agents|recordings|sessions|document|oidc|"
                r"telemetry|hq-client|matrix|recorder|sync|syncd|agent|llm|ported|nse|"
                r"graph-query|cli)|matrix-sdk(-[a-z]+)*|rusqlite|libsqlite3-sys|"
                r"syncular-[a-z0-9-]+|tauri(-[a-z]+)*|reqwest|hyper|ureq|tokio|"
                r"gix(-[a-z-]+)*|cc|bindgen"
            ),
            detail="links a crate outside keeper-graph-protocol's lean boundary",
        ),
    ),
    "jobs-api-lean": (
        BoundaryCheck(
            packages=("keeper-jobs-api",),
            edges="normal,build",
            all_features=False,
            targets=("all",),
            forbidden=(
                r"keeper|keeper-(core|notes|agents|recordings|sessions|sync|syncd|"
                r"agent|llm|ported|nse|graph|graph-query|graph-protocol|cli|replica|"
                r"ports|testkit|accounts)|matrix-sdk(-[a-z]+)*|rusqlite|libsqlite3-sys|"
                r"syncular-[a-z0-9-]+|tauri(-[a-z]+)*|reqwest|hyper|ureq|tokio|"
                r"async-std|smol|futures(-[a-z]+)*|gix(-[a-z-]+)*"
            ),
            detail="links a crate outside keeper-jobs-api's lean boundary",
        ),
    ),
    "android-graph": (
        BoundaryCheck(
            packages=("keeper",),
            edges="normal,build",
            all_features=False,
            targets=("aarch64-linux-android",),
            forbidden=(
                r"keyring|linux-keyutils|tray-icon|"
                r"tauri-plugin-(global-shortcut|autostart|updater|process)|"
                # keeper's TLS is rustls on every target. `openssl-sys` is SQLCipher's library
                # alone (D-118); what would put OpenSSL under a connection stays out.
                r"security-framework(-sys)?|objc2[a-z0-9-]*|ort|ort-sys|openssl|native-tls|"
                r"gtk|glib-sys|webkit2gtk[a-z0-9-]*|gstreamer(-sys)?|keeper-nse|"
                r"keeper-graph-query|keeper-cli|graphqlite|keeper-wire|keeper-wire-api|"
                r"tonic|rmcp|keeper-a2ui|keeper-a2ui-api|keeper-companion|"
                r"keeper-companion-api|keeper-companion-host|keeper-t3|"
                r"keeper-messages|keeper-messages-api|keeper-search"
            ),
            detail="links a desktop-only or forbidden crate on Android",
        ),
    ),
    "ios-graph": (
        BoundaryCheck(
            packages=("keeper",),
            edges="normal,build",
            all_features=False,
            targets=("aarch64-apple-ios",),
            forbidden=(
                r"gstreamer(-sys)?|keeper-wire|keeper-wire-api|tonic|rmcp|"
                r"keeper-a2ui|keeper-a2ui-api|keeper-companion|keeper-companion-api|"
                r"keeper-companion-host|keeper-t3|keeper-messages|keeper-messages-api|"
                r"keeper-search"
            ),
            detail="links a desktop-only or forbidden crate on iOS",
        ),
    ),
    "app-mcp-free": (
        BoundaryCheck(
            packages=("keeper",),
            edges="normal,build",
            all_features=False,
            targets=("host", "aarch64-apple-darwin", "x86_64-apple-darwin"),
            forbidden=r"rmcp(-macros)?",
            detail="links rmcp in keeper's tree",
        ),
    ),
    "daemon-lean": (
        BoundaryCheck(
            packages=("keeper-web-host",),
            edges="normal",
            all_features=False,
            targets=("all",),
            forbidden=r"keeper-core|rusqlite|keeper-runtime|keeper-daemon|keeper-graph",
            detail="keeper-web-host links keeper-core, a store or the runtime",
        ),
        BoundaryCheck(
            packages=("keeper-daemon", "keeperd", "keeper-web-host"),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=(
                r"tauri(-[a-z]+)*|wry|tao|webkit2gtk[a-z0-9-]*|gtk(-sys)?|"
                r"gdk[a-z0-9-]*|soup3(-sys)?|javascriptcore-rs(-sys)?|objc2-web-kit|"
                r"webview2-com(-sys)?|gstreamer(-sys)?|keeper-recorder|rmcp(-[a-z]+)*|"
                r"keeper-graph-query|graphqlite"
            ),
            detail="a tauri, webview, gtk, gstreamer, recorder, rmcp or graph-engine crate in daemon tree",
        ),
        BoundaryCheck(
            packages=("keeper",),
            edges="normal,build",
            all_features=False,
            targets=("aarch64-apple-ios", "aarch64-linux-android"),
            required=("keeper-daemon",),
            detail="mobile app does not embed keeper-daemon",
        ),
        BoundaryCheck(
            packages=("keeper-daemon",),
            edges="normal,build",
            all_features=False,
            targets=("aarch64-apple-ios", "aarch64-linux-android"),
            forbidden=(
                r"keeper-wire|keeper-wire-api|keeper-a2ui|keeper-a2ui-api|"
                r"keeper-companion|keeper-companion-api|keeper-companion-host|"
                r"keeper-t3|keeper-messages|keeper-messages-api"
            ),
            detail="mobile keeper-daemon links wire, A2UI, companion or messages crates",
        ),
    ),
    "cli-a2ui-free": (
        BoundaryCheck(
            packages=("keeper-cli",),
            edges="normal,build",
            all_features=False,
            targets=("all",),
            forbidden=r"keeper-a2ui(-api)?",
            detail="an A2UI crate in keeper-cli's normal tree",
        ),
    ),
    # The keys of a device's local data stay with the programs that ask a person for them. Every
    # other member, a new one too, knows the port alone (keeper-ports' `sealed`). Names are added
    # here by a decision of their own: keeper-key (holds the root key on Linux, D-118 AD-12) and
    # keeper-migrate (copies, checks and switches stores during migration, D-118 AD-23). Only
    # keeperd and the program that asks a person for the key link them, and both are here already.
    "vault-free": (
        BoundaryCheck(
            every_member_but=frozenset(
                {
                    "keeper-vault",
                    "keeper-sealed",
                    "keeper-key",
                    "keeper-migrate",
                    "keeperd",
                    "keeper",
                }
            ),
            edges="normal,build",
            all_features=True,
            targets=("all",),
            forbidden=r"keeper-vault|keeper-sealed|keeper-key|keeper-migrate",
            detail="links the vault",
        ),
    ),
    "one-sqlite": SingletonCheck(
        crate="libsqlite3-sys",
        edges="normal,build",
        expected_count=1,
        detail="expected exactly one libsqlite3-sys version in workspace normal/build tree",
    ),
}


def target_guaranteed_on_host(target: str | None) -> bool:
    """Conservative host-target predicate for non-optional lower-bound proofs."""
    return target is None or target == NON_WASM_TARGET_CFG


class MetadataGraph:
    """In-memory dependency graph parsed from one `cargo metadata --format-version 1` pass."""

    def __init__(self, metadata: dict, *, target_filtered: bool = False) -> None:
        self.id_to_name: dict[str, str] = {p["id"]: p["name"] for p in metadata["packages"]}
        self.pkg_by_id: dict[str, dict] = {p["id"]: p for p in metadata["packages"]}
        self.member_ids: set[str] = set(metadata["workspace_members"])
        self.default_member_ids: set[str] = set(
            metadata.get("workspace_default_members") or metadata["workspace_members"]
        )
        self.name_to_id: dict[str, str] = {
            p["name"]: p["id"] for p in metadata["packages"] if p["id"] in self.member_ids
        }
        self.members: set[str] = set(self.name_to_id)
        self.target_filtered = target_filtered

        self.adj_nb: dict[str, list[str]] = {}
        self.adj_n: dict[str, list[str]] = {}
        self.non_opt_nb: dict[str, list[str]] = {}
        self.non_opt_n: dict[str, list[str]] = {}

        for node in metadata["resolve"]["nodes"]:
            nid = node["id"]
            pkg = self.pkg_by_id[nid]
            # Exact (dep_name, kind, target) tuples declared non-optional in this package's manifest.
            uncond_keys = {
                (d["name"], d.get("kind"), d.get("target"))
                for d in pkg["dependencies"]
                if not d.get("optional", False)
            }

            nb: list[str] = []
            n_only: list[str] = []
            non_opt_nb: list[str] = []
            non_opt_n: list[str] = []

            for dep in node["deps"]:
                dep_id = dep["pkg"]
                dep_name = self.id_to_name[dep_id]
                dep_kinds = dep.get("dep_kinds", [])

                has_nb = any(dk.get("kind") in (None, "build") for dk in dep_kinds)
                has_n = any(dk.get("kind") is None for dk in dep_kinds)
                if has_nb:
                    nb.append(dep_id)
                if has_n:
                    n_only.append(dep_id)

                for dk in dep_kinds:
                    kind = dk.get("kind")
                    target = dk.get("target")
                    if kind not in (None, "build"):
                        continue
                    if (dep_name, kind, target) not in uncond_keys:
                        continue
                    # Under `--filter-platform <target>`, Cargo keeps an edge's non-matching
                    # `dep_kinds` entries whenever another kind (e.g. dev-dependencies) keeps
                    # the same dep alive on `<target>`. Only `target is None` is guaranteed active
                    # without evaluating `cfg(...)` expressions.
                    if target is not None and (
                        target_filtered or not target_guaranteed_on_host(target)
                    ):
                        continue
                    if dep_id not in non_opt_nb:
                        non_opt_nb.append(dep_id)
                    if kind is None and dep_id not in non_opt_n:
                        non_opt_n.append(dep_id)

            self.adj_nb[nid] = nb
            self.adj_n[nid] = n_only
            self.non_opt_nb[nid] = non_opt_nb
            self.non_opt_n[nid] = non_opt_n

    def _graph(self, edges: str, *, non_optional_only: bool = False) -> dict[str, list[str]]:
        if edges == "normal":
            return self.non_opt_n if non_optional_only else self.adj_n
        if edges == "normal,build":
            return self.non_opt_nb if non_optional_only else self.adj_nb
        raise ValueError(f"unsupported edge filter: {edges}")

    def reach_ids(
        self,
        start_ids: set[str] | list[str],
        edges: str = "normal,build",
        *,
        direct: bool = False,
        non_optional_only: bool = False,
    ) -> set[str]:
        graph = self._graph(edges, non_optional_only=non_optional_only)
        if direct:
            out: set[str] = set()
            for sid in start_ids:
                out.update(graph.get(sid, ()))
            return out
        seen = set(start_ids)
        queue = deque(start_ids)
        while queue:
            current = queue.popleft()
            for nxt in graph.get(current, ()):
                if nxt not in seen:
                    seen.add(nxt)
                    queue.append(nxt)
        return seen

    def reach_names(
        self,
        package: str,
        edges: str = "normal,build",
        *,
        direct: bool = False,
        non_optional_only: bool = False,
    ) -> set[str]:
        pkg_id = self.name_to_id[package]
        ids = self.reach_ids([pkg_id], edges, direct=direct, non_optional_only=non_optional_only)
        return {self.id_to_name[pid] for pid in ids}


class GraphContext:
    """Caches workspace metadata, platform-filtered metadata, and exact cargo tree queries."""

    def __init__(self, manifest: Path) -> None:
        self.manifest = manifest
        self._superset: MetadataGraph | None = None
        self._target_graphs: dict[str, MetadataGraph] = {}
        self._tree_cache: dict[tuple[str, str, bool, str, bool], tuple[str | None, list[str]]] = {}

    def cargo(self, *args: str) -> subprocess.CompletedProcess[str]:
        result = subprocess.run(
            ["cargo", *args, "--manifest-path", str(self.manifest)],
            text=True,
            stdout=subprocess.PIPE,
        )
        if result.returncode:
            raise SystemExit(result.returncode)
        return result

    def superset(self) -> MetadataGraph:
        if self._superset is None:
            raw = self.cargo("metadata", "--format-version", "1", "--all-features").stdout
            self._superset = MetadataGraph(json.loads(raw), target_filtered=False)
        return self._superset

    def for_target(self, target: str) -> MetadataGraph:
        if target not in self._target_graphs:
            raw = self.cargo(
                "metadata", "--format-version", "1", "--filter-platform", target
            ).stdout
            self._target_graphs[target] = MetadataGraph(json.loads(raw), target_filtered=True)
        return self._target_graphs[target]

    def tree(
        self,
        package: str,
        *,
        edges: str = "normal,build",
        all_features: bool = True,
        target: str = "all",
        direct: bool = False,
    ) -> tuple[str | None, list[str]]:
        key = (package, edges, all_features, target, direct)
        if key not in self._tree_cache:
            args = ["tree", "-p", package, "-e", edges, "--prefix", "none", "--format", "{p}"]
            if all_features:
                args.append("--all-features")
            if target != "host":
                args += ["--target", target]
            if direct:
                args += ["--depth", "1"]
            lines = self.cargo(*args).stdout.splitlines()
            crates: list[str] = []
            for line in lines:
                match = TREE_LINE_RE.match(line)
                if match:
                    crates.append(match.group(1))
            root = crates[0] if crates else None
            self._tree_cache[key] = (root, crates)
        return self._tree_cache[key]

    def crate_instance_count(self, crate: str, *, edges: str = "normal,build") -> int:
        # Query the full workspace tree rather than `-i <crate>`: when two versions of `<crate>`
        # are linked simultaneously, `-i <crate>` aborts with "specification is ambiguous", whereas
        # scanning `{p}` lines accurately counts distinct package instances (0, 1, or 2+).
        # Strip cargo tree's trailing ` (*)` dedupe marker so one crate visited via multiple parents
        # is never double-counted.
        lines = self.cargo(
            "tree", "-e", edges, "--prefix", "none", "--format", "{p}",
        ).stdout.splitlines()
        prefix = re.compile(rf"^{re.escape(crate)} v\S+")
        instances = {
            re.sub(r"\s+\(\*\)$", "", line.strip())
            for line in lines
            if prefix.match(line)
        }
        return len(instances)


def check_member(
    name: str,
    role: str,
    resolved: set[str],
    direct_deps: set[str] | None,
    members: set[str],
    roles: dict[str, str],
) -> list[str]:
    member_errors: list[str] = []
    for dependency in sorted(resolved):
        other = roles.get(dependency)
        first_party = dependency in members or dependency.startswith("keeper-") or dependency == "keeper"
        if first_party and other is None:
            member_errors.append(f"{name}: first-party dependency {dependency} has no declared role")
        if role != "composition-root" and other == "provider":
            member_errors.append(f"{name} ({role}) reaches provider {dependency}")
        if other in {"runtime", "transport"} and role not in {"composition-root", "transport"}:
            member_errors.append(f"{name} ({role}) reaches {other} {dependency}")
        if other == "adapter" and role != "composition-root":
            member_errors.append(f"{name} ({role}) reaches adapter {dependency}")
        if role in {"implementation", "path-leaf", "folder-leaf", "leaf"} and other in {"legacy", "implementation"}:
            member_errors.append(f"{name} ({role}) reaches {other} {dependency}")
        if role == "contract" and (
            other in {"port", "provider", "implementation", "composition-root", "legacy"}
            or re.fullmatch(r"syncular-.*|rusqlite|libsqlite3-sys|tokio|tauri.*|matrix-sdk.*", dependency)
        ):
            member_errors.append(f"{name} (contract) reaches forbidden {dependency}")
        if role == "runtime" and re.fullmatch(r"rusqlite|libsqlite3-sys|syncular-.*|tauri.*|matrix-sdk.*", dependency):
            member_errors.append(f"{name} (runtime) reaches forbidden {dependency}")
        if role == "transport" and re.fullmatch(
            r"rusqlite|libsqlite3-sys|(?:tonic|prost|hyper|tower)(?:-.*)?", dependency
        ):
            member_errors.append(f"{name} (transport) reaches forbidden {dependency}")
    if direct_deps is not None:
        for dependency in sorted(direct_deps):
            if dependency not in roles:
                continue  # Third-party dependencies are not governed by these direct-edge rules.
            allowed = (
                role == "implementation" and roles[dependency] in {"port", "contract", "path-leaf", "folder-leaf"}
                or role == "folder-leaf" and roles[dependency] == "path-leaf"
                or role == "runtime" and roles[dependency] == "contract"
                or role == "transport" and roles[dependency] in {"contract", "runtime", "transport"}
                or role == "adapter" and roles[dependency] in {"legacy", "contract", "path-leaf", "folder-leaf"}
            )
            if not allowed:
                member_errors.append(f"{name} ({role}) has forbidden direct edge to {dependency}")
    return member_errors


def check_module_edges(ctx: GraphContext, roles_path: Path) -> list[str]:
    roles: dict[str, str] = json.loads(roles_path.read_text(encoding="utf-8"))
    graph = ctx.superset()
    members = graph.members
    errors: list[str] = []

    for name in sorted(members):
        if roles.get(name) not in KINDS:
            errors.append(f"{name}: missing or invalid declared role")
    for name in sorted(roles.keys() - members):
        errors.append(f"{name}: role declared for a non-member")
    if errors:
        return errors

    for name in sorted(members):
        role = roles[name]
        resolved = graph.reach_names(name, "normal,build") - {name}
        direct_deps = (
            graph.reach_names(name, "normal,build", direct=True) - {name}
            if role in DIRECT_EDGE_ROLES
            else None
        )
        member_errors = check_member(name, role, resolved, direct_deps, members, roles)
        if member_errors:
            _, exact_all = ctx.tree(name, edges="normal,build", all_features=True, target="all")
            exact_resolved = set(exact_all) - {name}
            exact_direct = None
            if role in DIRECT_EDGE_ROLES:
                _, exact_d = ctx.tree(
                    name, edges="normal,build", all_features=True, target="all", direct=True
                )
                exact_direct = set(exact_d) - {name}
            errors.extend(check_member(name, role, exact_resolved, exact_direct, members, roles))
    return errors


def _forbidden_in_set(crates: set[str], check: BoundaryCheck) -> list[str]:
    bad: set[str] = set()
    if check.forbidden is not None:
        rx = re.compile(check.forbidden)
        bad.update(c for c in crates if rx.fullmatch(c))
    if check.allowed_first_party is not None:
        bad.update(
            c for c in crates if FIRST_PARTY_RE.match(c) and c not in check.allowed_first_party
        )
    return sorted(bad)


def check_boundary_check(ctx: GraphContext, rule_name: str, check: BoundaryCheck) -> list[str]:
    superset = ctx.superset()
    errors: list[str] = []

    packages = check.packages
    if check.every_member_but is not None:
        packages = tuple(sorted(superset.members - check.every_member_but))
    for pkg in packages:
        if pkg not in superset.members:
            errors.append(f"check:{rule_name}: workspace member {pkg} not found")
            continue

        sup_names = superset.reach_names(pkg, check.edges)
        sup_for_forbidden = (sup_names - {pkg}) if check.exclude_root else sup_names
        sup_bad = _forbidden_in_set(sup_for_forbidden, check)
        sup_missing = [req for req in check.required if req not in sup_names]

        for target in check.targets:
            # Fast failure: a required crate missing even from the superset cannot exist in any subset.
            if sup_missing:
                errors.append(
                    f"check:{rule_name}: {pkg} ({target}) {check.detail}: "
                    f"missing {', '.join(sup_missing)}"
                )
                continue

            # Fast pass #1: superset already proves 0 forbidden crates and nothing is required.
            if not sup_bad and not check.required:
                continue

            # Fast pass #2: for target-specific default-feature rules, resolve once per target triple
            # via `cargo metadata --filter-platform <target>` before falling back to `cargo tree`.
            if target not in ("all", "host") and not check.all_features:
                tgraph = ctx.for_target(target)
                t_names = tgraph.reach_names(pkg, check.edges)
                t_for_forbidden = (t_names - {pkg}) if check.exclude_root else t_names
                t_bad = _forbidden_in_set(t_for_forbidden, check)
                t_non_opt = tgraph.reach_names(pkg, check.edges, non_optional_only=True)
                t_unconfirmed_req = [req for req in check.required if req not in t_non_opt]
                if not t_bad and not t_unconfirmed_req:
                    continue

            # Exact verification via cached `cargo tree` to eliminate workspace feature unification
            # or target-cfg false positives.
            root, crates = ctx.tree(
                pkg,
                edges=check.edges,
                all_features=check.all_features,
                target=target,
            )
            if root != pkg:
                errors.append(
                    f"check:{rule_name}: expected root {pkg} in cargo tree ({target}), got {root!r}"
                )
                continue

            exact_set = set(crates[1:]) if check.exclude_root else set(crates)
            exact_bad = _forbidden_in_set(exact_set, check)
            if exact_bad:
                errors.append(
                    f"check:{rule_name}: {pkg} ({target}) {check.detail}: {', '.join(exact_bad)}"
                )

            all_exact = set(crates)
            exact_missing = [req for req in check.required if req not in all_exact]
            if exact_missing:
                errors.append(
                    f"check:{rule_name}: {pkg} ({target}) {check.detail}: "
                    f"missing {', '.join(exact_missing)}"
                )

    return errors


def check_singleton(ctx: GraphContext, rule_name: str, check: SingletonCheck) -> list[str]:
    superset = ctx.superset()
    upper_ids = {
        pid
        for pid in superset.reach_ids(superset.default_member_ids, check.edges)
        if superset.id_to_name[pid] == check.crate
    }
    if len(upper_ids) < check.expected_count:
        return [
            f"check:{rule_name}: {check.detail} (found {len(upper_ids)} in workspace metadata)"
        ]

    if len(upper_ids) == check.expected_count:
        lower_ids = {
            pid
            for pid in superset.reach_ids(
                superset.default_member_ids, check.edges, non_optional_only=True
            )
            if superset.id_to_name[pid] == check.crate
        }
        if len(lower_ids) == check.expected_count:
            return []

    exact_count = ctx.crate_instance_count(check.crate, edges=check.edges)
    if exact_count != check.expected_count:
        return [
            f"check:{rule_name}: {check.detail} (found {exact_count})"
        ]
    return []


def check_rule(ctx: GraphContext, rule_name: str, roles_path: Path) -> list[str]:
    if rule_name == "module-edges":
        return check_module_edges(ctx, roles_path)
    spec = BOUNDARY_RULES[rule_name]
    if isinstance(spec, SingletonCheck):
        return check_singleton(ctx, rule_name, spec)
    errors: list[str] = []
    for check in spec:
        errors.extend(check_boundary_check(ctx, rule_name, check))
    return errors


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Enforce workspace module roles and crate dependency boundaries."
    )
    parser.add_argument(
        "--all",
        action="store_true",
        help="Run module-edges and all declarative crate boundary rules over one metadata pass.",
    )
    parser.add_argument(
        "--rule",
        action="append",
        dest="rules",
        metavar="NAME",
        help="Run only the named rule (may be passed multiple times; 'module-edges' is also valid).",
    )
    parser.add_argument(
        "--list-rules",
        action="store_true",
        help="List all declared crate boundary rule names and exit.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.list_rules:
        for name in BOUNDARY_RULES:
            print(name)
        return 0

    manifest = Path(os.environ.get("KEEPER_MODULE_MANIFEST", ROOT / "src-tauri/Cargo.toml"))
    roles_path = Path(os.environ.get("KEEPER_MODULE_ROLES", ROOT / "scripts/module-roles.json"))
    ctx = GraphContext(manifest)

    if args.all and args.rules:
        raise SystemExit("check-module-edges: pass either --all or --rule, not both")

    if args.all:
        selected = ["module-edges", *BOUNDARY_RULES.keys()]
    elif args.rules:
        valid = {"module-edges", *BOUNDARY_RULES.keys()}
        unknown = [r for r in args.rules if r not in valid]
        if unknown:
            raise SystemExit(
                f"check-module-edges: unknown rule(s): {', '.join(unknown)} "
                f"(valid: {', '.join(sorted(valid))})"
            )
        selected = list(dict.fromkeys(args.rules))
    else:
        selected = ["module-edges"]

    errors: list[str] = []
    for rule_name in selected:
        errors.extend(check_rule(ctx, rule_name, roles_path))

    if errors:
        raise SystemExit("\n".join(errors))

    members_count = len(ctx.superset().members)
    if args.all:
        print(
            f"module dependency roles and {len(BOUNDARY_RULES)} crate boundary rules passed "
            f"({members_count} workspace members)"
        )
    elif selected == ["module-edges"]:
        print(f"module dependency roles passed ({members_count} workspace members)")
    elif len(selected) == 1:
        print(f"check:{selected[0]} passed")
    else:
        print(f"crate boundary rules passed ({', '.join(selected)})")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
