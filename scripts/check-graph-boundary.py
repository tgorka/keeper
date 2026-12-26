#!/usr/bin/env python3
"""Fail closed on graph worker linkage, mobile reachability and unsafe inventory drift.

The graph worker `keeper-graph-query` carries exactly the eleven audited allowances U01-U11
(docs/constraints-and-limitations.md) and six named exports; `allocation.rs` and `native.rs`
stay byte-identical to the reviewed 110.1 sources. Core, the graph client, protocol and the
headless command line `keeper-cli` carry no unsafe.
"""
from collections import deque
import hashlib
import json
import pathlib
import re
import signal
import subprocess
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parents[1]
MANIFEST = ROOT / 'src-tauri/Cargo.toml'


def load_graph(target='all'):
    """Resolve the workspace dependency graph in one `cargo metadata` call."""
    cmd = ['cargo', 'metadata', '--manifest-path', str(MANIFEST),
           '--format-version', '1', '--all-features']
    if target != 'all':
        cmd += ['--filter-platform', target]
    meta = json.loads(subprocess.check_output(cmd, text=True))
    id_to_pkg = {p['id']: p for p in meta['packages']}
    member_ids = set(meta['workspace_members'])
    name_to_id = {p['name']: p['id'] for p in meta['packages'] if p['id'] in member_ids}
    member_paths = {p['name']: pathlib.Path(p['manifest_path'])
                    for p in meta['packages'] if p['id'] in member_ids}
    adj_nb, adj_nbd = {}, {}
    for node in meta['resolve']['nodes']:
        nid = node['id']
        adj_nb[nid] = [d['pkg'] for d in node['deps']
                       if any(dk.get('kind') in (None, 'build') for dk in d.get('dep_kinds', []))]
        adj_nbd[nid] = [d['pkg'] for d in node['deps']
                        if any(dk.get('kind') in (None, 'build', 'dev') for dk in d.get('dep_kinds', []))]
    return {'id_to_pkg': id_to_pkg, 'name_to_id': name_to_id, 'member_paths': member_paths,
            'adj_nb': adj_nb, 'adj_nbd': adj_nbd}


def reachable_nb(graph, package):
    start = graph['name_to_id'][package]
    seen, queue = {start}, deque([start])
    adj = graph['adj_nb']
    while queue:
        cur = queue.popleft()
        for nxt in adj.get(cur, ()):
            if nxt not in seen:
                seen.add(nxt)
                queue.append(nxt)
    pkgs = graph['id_to_pkg']
    return [f"{pkgs[pid]['name']} v{pkgs[pid]['version']}" for pid in seen]


def reaches_with_root_dev(graph, member, target_name):
    """Whether `member` reaches `target_name` via depth-1 normal/build/dev + transitive normal/build."""
    start = graph['name_to_id'][member]
    seen, queue = {start}, deque()
    for nxt in graph['adj_nbd'].get(start, ()):
        if nxt not in seen:
            seen.add(nxt)
            queue.append(nxt)
    pkgs, adj = graph['id_to_pkg'], graph['adj_nb']
    while queue:
        cur = queue.popleft()
        if pkgs[cur]['name'] == target_name:
            return True
        for nxt in adj.get(cur, ()):
            if nxt not in seen:
                seen.add(nxt)
                queue.append(nxt)
    return False


GRAPHS = {
    'all': load_graph('all'),
    'aarch64-apple-ios': load_graph('aarch64-apple-ios'),
    'aarch64-linux-android': load_graph('aarch64-linux-android'),
}


def raw_tree(package, target='all'):
    return subprocess.check_output(['cargo', 'tree', '--manifest-path', str(MANIFEST), '-p', package,
                                    '--all-features', '--target', target, '-e', 'normal,build', '--prefix', 'none'], text=True)


def reject_tree(package, pattern, target='all'):
    lines = reachable_nb(GRAPHS[target], package)
    if any(re.match(pattern + r' v', line) for line in lines):
        # Confirm via exact per-package `cargo tree` so workspace feature unification never false-positives.
        reject(raw_tree(package, target), pattern)


def reject(text, pattern):
    bad = [line for line in text.splitlines() if re.match(pattern + r' v', line)]
    if bad:
        raise SystemExit('forbidden graph dependency: ' + ', '.join(bad))

reject_tree('keeper-graph-protocol', r'(keeper-(core|notes|agents|recordings|sessions|document|oidc|telemetry|hq-client|recorder|matrix|graph|graph-query|cli)|matrix-sdk.*|syncular.*|rusqlite|libsqlite3-sys|tauri.*|reqwest|hyper|tokio|cap|nix|landlock|seccompiler)')
reject_tree('keeper-graph-query', r'(keeper-core|keeper-notes|keeper-agents|keeper-recordings|keeper-sessions|keeper-document|keeper-oidc|keeper-telemetry|keeper-hq-client|keeper-recorder|keeper-matrix|keeper-graph|matrix-sdk.*|syncular.*|tauri.*|tokio|rayon.*)')
for package in ['keeper-core', 'keeper-notes', 'keeper-agents', 'keeper-recordings', 'keeper-sessions', 'keeper-document', 'keeper-oidc', 'keeper-telemetry', 'keeper-hq-client', 'keeper-recorder', 'keeper-matrix', 'keeper-graph', 'keeper-cli']:
    reject_tree(package, r'(keeper-graph-query|graphqlite.*)')
for target in ['aarch64-apple-ios', 'aarch64-linux-android']:
    for package in ['keeper', 'keeper-core', 'keeper-notes', 'keeper-agents', 'keeper-recordings', 'keeper-sessions', 'keeper-document', 'keeper-oidc', 'keeper-telemetry', 'keeper-hq-client', 'keeper-recorder', 'keeper-matrix', 'keeper-agent', 'keeper-nse', 'keeper-graph', 'keeper-graph-protocol']:
        reject_tree(package, r'(keeper-graph-query|keeper-cli|graphqlite.*|cap|landlock|seccompiler)', target)
    # The graph client is its own crate. On a phone the app alone links it, through keeper-daemon, for the
    # map it reads there (D-116): what binds it is `GraphMap`, which declares no operation that changes the
    # graph. No other mobile closure gains it, the notification extension's least of all. This is stricter
    # than invariant 5 (which forbids only `human-reads` outside keeper-cli, on every target).
    for package in ['keeper-core', 'keeper-notes', 'keeper-agents', 'keeper-recordings', 'keeper-sessions', 'keeper-document', 'keeper-oidc', 'keeper-telemetry', 'keeper-hq-client', 'keeper-recorder', 'keeper-matrix', 'keeper-agent', 'keeper-nse']:
        reject_tree(package, r'keeper-graph', target)
    reject_tree('keeper-graph-query', r'(rusqlite|libsqlite3-sys|cap|nix|rustix|landlock|seccompiler)', target)

CRATES = ROOT / 'src-tauri/crates'
# A person's graph reader (`human-reads`) is compiled only for keeper's own headless command
# line: not in keeper-graph's default closure, not enabled through `[workspace.dependencies]`,
# and enabled by no workspace member but keeper-cli (the agent runtime must never obtain a
# HumanReader). Checked on the parsed manifests, then on cargo's resolved feature graph.
GRAPH_CLIENT = 'keeper-graph'
HUMAN = 'human-reads'


def default_closure(features):
    seen, todo = set(), list(features.get('default', []))
    while todo:
        name = todo.pop()
        if name in seen:
            continue
        seen.add(name)
        todo.extend(features.get(name, []))
    return seen


def dependency_tables(doc):
    for key in ('dependencies', 'dev-dependencies', 'build-dependencies'):
        yield doc.get(key, {})
    for target in doc.get('target', {}).values():
        for key in ('dependencies', 'dev-dependencies', 'build-dependencies'):
            yield target.get(key, {})


def enables_human_reads(doc, inherited):
    """Whether a member manifest enables keeper-graph's human-reads."""
    for table in dependency_tables(doc):
        dep = table.get(GRAPH_CLIENT)
        if isinstance(dep, dict):
            if HUMAN in dep.get('features', []) or (dep.get('workspace') is True and inherited):
                return True
    return any(v in (GRAPH_CLIENT + '/' + HUMAN, GRAPH_CLIENT + '?/' + HUMAN)
               for values in doc.get('features', {}).values() for v in values)


def human_reads_violations(root_doc, members):
    """`members`: {crate name: parsed manifest}. Every way human-reads reaches another crate than keeper-cli."""
    found = []
    if HUMAN in default_closure(members[GRAPH_CLIENT].get('features', {})):
        found.append('keeper-graph enables human-reads by default')
    root_graph = root_doc.get('workspace', {}).get('dependencies', {}).get(GRAPH_CLIENT)
    inherited = isinstance(root_graph, dict) and HUMAN in root_graph.get('features', [])
    if inherited:
        found.append('[workspace.dependencies] keeper-graph enables human-reads')
    enablers = sorted(name for name, doc in members.items()
                      if name != GRAPH_CLIENT and enables_human_reads(doc, inherited))
    if enablers != ['keeper-cli']:
        found.append(f'human-reads enabled outside the headless command line: {enablers}')
    return found


ROOT_TEXT = MANIFEST.read_text()
LOCK = MANIFEST.parent / 'Cargo.lock'


def members():
    """Every workspace member, from cargo itself, by package name: wherever it lives."""
    meta = json.loads(subprocess.check_output(
        ['cargo', 'metadata', '--no-deps', '--format-version', '1', '--manifest-path', str(MANIFEST)],
        text=True))
    return {p['name']: pathlib.Path(p['manifest_path']) for p in meta['packages']
            if p['id'] in meta['workspace_members']}


def parsed(root_text, member_text):
    return tomllib.loads(root_text), {n: tomllib.loads(t) for n, t in member_text.items()}


MEMBER_PATH = GRAPHS['all']['member_paths']
MEMBER_TEXT = {n: p.read_text() for n, p in MEMBER_PATH.items()}
violations = human_reads_violations(*parsed(ROOT_TEXT, MEMBER_TEXT))
if violations:
    raise SystemExit('; '.join(violations))
# Self-tests: each mutation of the (passing) real manifests must fail the guard (r2 review
# M1, M3, M5).
GRAPH = MEMBER_TEXT[GRAPH_CLIENT]
if 'human-reads = []\n' not in GRAPH or '[workspace.dependencies]\n' not in ROOT_TEXT:
    raise SystemExit('guard self-test anchors missing')
MUTANTS = {
    'M1 default after the feature': (ROOT_TEXT, {**MEMBER_TEXT, GRAPH_CLIENT: GRAPH.replace(
        'human-reads = []\n', 'human-reads = []\ndefault = ["human-reads"]\n')}),
    'M3 transitive default': (ROOT_TEXT, {**MEMBER_TEXT, GRAPH_CLIENT: GRAPH.replace(
        'human-reads = []\n', 'human-reads = []\ndefault = ["people"]\npeople = ["human-reads"]\n')}),
    'M5 workspace dependency': (ROOT_TEXT.replace(
        '[workspace.dependencies]\n',
        '[workspace.dependencies]\nkeeper-graph = { path = "crates/keeper-graph", features = ["human-reads"] }\n'),
        MEMBER_TEXT),
}
for label, (root_text, member_text) in MUTANTS.items():
    if not human_reads_violations(*parsed(root_text, member_text)):
        raise SystemExit(f'human-reads guard self-test not caught: {label}')


# The resolved graph, over every target, every feature and every edge kind (normal, build,
# dev): no member but keeper-cli can compile keeper-graph with human-reads. keeper-graph
# itself is the default-closure check above (`--all-features` would trivially enable it).
def resolves_human_reads(member):
    run = subprocess.run(
        ['cargo', 'tree', '--manifest-path', str(MANIFEST), '-p', member,
         '-e', 'normal,build,dev,features', '--all-features', '--target', 'all',
         '-i', GRAPH_CLIENT, '--prefix', 'none'], text=True, capture_output=True)
    if run.returncode != 0:
        if 'did not match any packages' in run.stderr:
            return False  # the member does not depend on keeper-graph
        raise SystemExit(f'cargo tree failed for {member}: {run.stderr.strip()}')
    return f'{GRAPH_CLIENT} feature "{HUMAN}"' in run.stdout


def resolved_violations(names, graph=None, stop_on_first=False):
    if graph is None:
        graph = load_graph('all')
    found = []
    for member in sorted(names):
        if member == GRAPH_CLIENT:
            continue
        # A member that cannot reach keeper-graph under --all-features across all targets
        # (depth-1 normal/build/dev + transitive normal/build) can never resolve human-reads.
        enabled = (resolves_human_reads(member)
                   if reaches_with_root_dev(graph, member, GRAPH_CLIENT) else False)
        if enabled != (member == 'keeper-cli'):
            found.append(f'{member} resolves keeper-graph human-reads: {enabled}')
            if stop_on_first:
                return found
    return found


def all_violations(stop_on_first=True):
    """Both layers over the members cargo enumerates now (used by the on-disk self-tests).
    When `stop_on_first` is True, stops after layer-1 manifest violations or the first
    layer-2 violation to keep mutation self-tests fast."""
    path = members()
    text = {n: p.read_text() for n, p in path.items()}
    manifest_found = human_reads_violations(*parsed(MANIFEST.read_text(), text))
    if stop_on_first and manifest_found:
        return manifest_found
    return manifest_found + resolved_violations(path, stop_on_first=stop_on_first)


found = resolved_violations(MEMBER_PATH, graph=GRAPHS['all'])
if found:
    raise SystemExit('; '.join(found))


class Mutation:
    """On-disk self-test edits, undone byte for byte on every exit path: normal return, an
    exception, SIGINT, SIGTERM or SIGHUP (then exit 128 + n). The lock file is always restored."""

    def __init__(self):
        self.saved = {LOCK: LOCK.read_bytes()}
        self.created = []

    def write(self, path, text):
        if path not in self.saved:
            if path.exists():
                self.saved[path] = path.read_bytes()
            else:
                self.created.append(path)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text)

    def restore(self):
        for path, data in self.saved.items():
            path.write_bytes(data)
        for path in reversed(self.created):
            path.unlink(missing_ok=True)
        for path in reversed(self.created):
            for parent in path.parents:
                if parent == MANIFEST.parent:
                    break
                try:
                    parent.rmdir()
                except OSError:
                    break
        self.saved, self.created = {}, []

    def __enter__(self):
        self.previous = {}

        def stop(number, _frame):
            self.restore()
            sys.exit(128 + number)

        for number in (signal.SIGTERM, signal.SIGHUP):
            self.previous[number] = signal.signal(number, stop)
        return self

    def __exit__(self, *_):
        try:
            self.restore()
        finally:
            for number, handler in self.previous.items():
                signal.signal(number, handler)


# Self-tests on disk, each of which must fail the guard:
# - N8 / N11 (r3 review): an indirect keeper-graph feature implying human-reads, enabled from a
#   macOS-only table or from a non-default member feature; invisible to the manifest scan,
#   caught by the resolved check;
# - X3 (r4 review): a new workspace member outside `crates/` enabling human-reads, which pins
#   the enumeration of members by cargo rather than by directory.
MACOS = "[target.'cfg(target_os = \"macos\")'.dependencies]\n"
FULL = 'human-reads = []\nfull = ["human-reads"]\n'
# The shell's macOS table already links the graph module (story 123.3); the plant
# widens that line's features, or adds the line where there is none.
SHELL_GRAPH = 'keeper-graph = { path = "../keeper-graph", features = ["module"] }\n'


def plant_macos_full(text):
    if SHELL_GRAPH in text:
        return text.replace(SHELL_GRAPH, SHELL_GRAPH.replace('["module"]', '["module", "full"]'))
    return text.replace(MACOS, MACOS + 'keeper-graph = { path = "../keeper-graph", features = ["full"] }\n')


OUTSIDE = MANIFEST.parent / 'kg1-guard-selftest/people'
SELF_TESTS = {
    'N8 indirect feature from a macOS table': lambda m: (
        m.write(MEMBER_PATH[GRAPH_CLIENT], GRAPH.replace('human-reads = []\n', FULL)),
        m.write(MEMBER_PATH['keeper'], plant_macos_full(MEMBER_TEXT['keeper']))),
    'N11 indirect feature from a non-default member feature': lambda m: (
        m.write(MEMBER_PATH[GRAPH_CLIENT], GRAPH.replace('human-reads = []\n', FULL)),
        m.write(MEMBER_PATH['keeper-agent'],
                MEMBER_TEXT['keeper-agent']
                + '\n[dependencies.keeper-graph]\npath = "../keeper-graph"\noptional = true\n'
                + '\n[features]\npeople = ["keeper-graph/full"]\n')),
    'X3 a member outside crates/': lambda m: (
        m.write(MANIFEST, ROOT_TEXT.replace(
            'members = [', 'members = ["kg1-guard-selftest/people", ', 1)),
        m.write(OUTSIDE / 'Cargo.toml',
                '[package]\nname = "people"\nversion = "0.0.0"\nedition = "2021"\npublish = false\n\n'
                '[dependencies]\nkeeper-graph = { path = "../../crates/keeper-graph", features = ["human-reads"] }\n'),
        m.write(OUTSIDE / 'src/lib.rs', '')),
}
if FULL in GRAPH or 'members = [' not in ROOT_TEXT or MACOS not in MEMBER_TEXT['keeper'] or OUTSIDE.exists():
    raise SystemExit('guard self-test anchors missing')
for label, apply in SELF_TESTS.items():
    with Mutation() as mutation:
        apply(mutation)
        caught = bool(all_violations())
    if not caught:
        raise SystemExit(f'human-reads guard self-test not caught: {label}')
INVENTORY = {
    'keeper-graph-query/src/native.rs': {'register'},
    'keeper-graph-query/src/allocation.rs': {'install_sqlite', 'native_malloc', 'native_free', 'native_calloc',
                                             'native_realloc', 'native_strdup', 'native_strndup', 'sqlite_malloc',
                                             'sqlite_realloc', 'sqlite_size'},
}
# The reviewed sources of U01-U11 (110.1 accepted head 56196413), with story 115.6's
# re-read of U01/U02/U09 against libsqlite3-sys 0.39.1 (SQLite 3.54.1): only those three
# version citations changed. Any edit reopens the inventory review.
REVIEWED = {
    'keeper-graph-query/src/allocation.rs': '0ba34dcaf602ef4053ad99d8068bd0d35d5c1fe172cf4ddda49d324dc50baafd',
    'keeper-graph-query/src/native.rs': '394ec2b33b59ff9074f4c5cd7d6a3f45d25f58e5d5509f56b9df60fae68d7636',
}
EXPORTS = sorted('keeper_graph_' + n for n in ['malloc', 'free', 'calloc', 'realloc', 'strdup', 'strndup'])
SAFE_CALLBACKS = {'sqlite_roundup', 'sqlite_init', 'sqlite_shutdown'}

def strip(source):
    """Blank comments and string/char literals (raw strings too), keeping offsets."""
    out, i, n = list(source), 0, len(source)
    def blank(a, b):
        for k in range(a, min(b, n)):
            if out[k] != '\n':
                out[k] = ' '
    raw = re.compile(r'b?r(#*)"')
    char = re.compile(r"'(\\.[^']*|[^\\'])'")
    while i < n:
        if source.startswith('//', i):
            j = source.find('\n', i); j = n if j < 0 else j; blank(i, j); i = j
        elif source.startswith('/*', i):
            depth, j = 1, i + 2
            while j < n and depth:
                if source.startswith('/*', j): depth += 1; j += 2
                elif source.startswith('*/', j): depth -= 1; j += 2
                else: j += 1
            blank(i, j); i = j
        elif (m := raw.match(source, i)) and not (i and (source[i - 1].isalnum() or source[i - 1] == '_')):
            end = source.find('"' + m.group(1), m.end())
            end = n if end < 0 else end + 1 + len(m.group(1))
            blank(i, end); i = end
        elif source[i] == '"':
            j = i + 1
            while j < n and source[j] != '"':
                j += 2 if source[j] == '\\' else 1
            blank(i, j + 1); i = j + 1
        elif m := char.match(source, i):
            blank(i, m.end()); i = m.end()
        else:
            i += 1
    return ''.join(out)

def block_end(text, start):
    depth = 0
    for k in range(start, len(text)):
        if text[k] == '{': depth += 1
        elif text[k] == '}':
            depth -= 1
            if depth == 0:
                return k + 1
    raise SystemExit('unbalanced braces')

def first_party(crate):
    return [p for p in (CRATES / crate).rglob('*.rs') if 'vendor' not in p.parts and 'target' not in p.parts]

for rel, digest in REVIEWED.items():
    if hashlib.sha256((CRATES / rel).read_bytes()).hexdigest() != digest:
        raise SystemExit(f'{rel} differs from its reviewed bytes')
if (CRATES / 'keeper-graph-query/examples').exists():
    raise SystemExit('the graph worker ships no examples')
if re.search(r'^\[(features|\[example\]\])', (CRATES / 'keeper-graph-query/Cargo.toml').read_text(), re.M):
    raise SystemExit('the graph worker has no cargo features and no examples')
# Every first-party Rust file of the graph crates (src, tests, build.rs), all cfgs
# alike: each `unsafe` token and export attribute must lie inside one of the eleven
# production functions; no other unsafe_code attribute form may exist.
allowances, exports = [], []
for crate in ['keeper-graph-query', 'keeper-graph-protocol', 'keeper-cli']:
    for path in first_party(crate):
        rel = str(path.relative_to(CRATES))
        raw_source = path.read_text()
        text = strip(raw_source)
        spans = []
        for m in re.finditer(r'#\s*!?\s*\[[^\]]*unsafe_code[^\]]*\]', text):
            if m.group(0) != '#[allow(unsafe_code)]':
                raise SystemExit(f'non-inventory unsafe_code attribute in {rel}: {m.group(0)}')
            item = re.compile(r'\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?:extern\s+\S*\s*)?fn\s+(\w+)').match(text, m.end())
            if not item:
                raise SystemExit(f'unsafe_code allowance not on a function in {rel}')
            name = item.group(1)
            if name in INVENTORY.get(rel, set()):
                allowances.append(name)
            else:
                raise SystemExit(f'allowance outside the approved inventory: {rel}::{name}')
            spans.append((m.start(), block_end(text, text.index('{', item.end()))))
        def inside(position):
            return any(a <= position < b for a, b in spans)
        for m in re.finditer(r'\bunsafe\b', text):
            if not inside(m.start()):
                raise SystemExit(f'unsafe outside an inventoried function in {rel} at byte {m.start()}')
        if re.search(r'\bunsafe\s+impl\b', text) or re.search(r'\bno_mangle\b', text):
            raise SystemExit(f'unsafe impl or no_mangle in {rel}')
        for m in re.finditer(r'export_name\s*=', text):
            if not inside(m.start()):
                raise SystemExit(f'export outside an inventoried function in {rel}')
            exports.append(re.compile(r'export_name\s*=\s*"([^"]+)"').match(raw_source, m.start()).group(1))
        for name in SAFE_CALLBACKS & set(re.findall(r'\bfn\s+(\w+)', text)):
            head = re.search(r'((?:#\[[^\]]*\]\s*)*)((?:pub\s+)?(?:unsafe\s+)?extern\s+\S*\s*fn\s+' + name + r')\b', text)
            if not head or 'unsafe' in head.group(0) or 'export' in head.group(1):
                raise SystemExit(f'safe callback {name} changed shape in {rel}')
for path in (CRATES / 'keeper-graph').rglob('*.rs'):
    if re.search(r'\bunsafe\b|unsafe_code', strip(path.read_text())):
        raise SystemExit(f'unsafe in credential-bearing graph client: {path}')
if len(allowances) != 11 or sorted(allowances) != sorted(set().union(*INVENTORY.values())):
    raise SystemExit(f'unsafe inventory drift: {sorted(allowances)}')
if sorted(exports) != EXPORTS:
    raise SystemExit(f'export inventory drift: {exports}')
worker = CRATES / 'keeper-graph-query'
for path in (worker / 'src').rglob('*.rs'):
    shipped = strip(path.read_text()).split('mod tests')[0]
    if 'std::thread' in shipped:
        raise SystemExit(f'thread use in shipped worker source: {path}')
    if 'set_limit(' in shipped and path.name == 'allocation.rs':
        raise SystemExit('Cap budget mutation in worker source')
# First-party native inputs: no C/C++/asm implementation outside the hashed vendor
# tree, and the redirect header only declares and maps.
native = [p for p in worker.rglob('*') if p.suffix in ('.c', '.cc', '.cpp', '.m', '.s', '.S')
          and 'vendor' not in p.parts and 'target' not in p.parts]
if native:
    raise SystemExit(f'first-party native implementation: {native}')
if '{' in strip((worker / 'native-allocation.h').read_text()):
    raise SystemExit('native-allocation.h must contain declarations and macros only')
ci = (ROOT/'.github/workflows/ci.yml').read_text()
line = next(line for line in ci.splitlines() if 'cargo check --workspace' in line and 'aarch64-apple-ios' in line)
if re.findall(r'--exclude\s+(\S+)', line) != ['keeper-graph-query','keeper-cli']:
    raise SystemExit('iOS workspace exclusion drift')
# P1 measurement tooling (110.5). What this checks, and only this: the keeper-graph-* and
# keeper-cli crates' examples directories hold exactly these two files; the protocol and
# keeper-cli manifests, parsed as TOML, declare no `bin` or `example` target and hold no
# string value naming an `examples` path component; and no file under those two crates'
# `src/` names the tooling. Other crates' manifests, packaging and build scripts are not
# inspected here.
MEASUREMENT = {'keeper-graph-protocol/examples/rc_corpus.rs', 'keeper-cli/examples/rc_spawner.rs'}
examples = {str(p.relative_to(CRATES)) for p in CRATES.glob('*/examples/*')
            if p.parent.parent.name.startswith('keeper-graph') or p.parent.parent.name == 'keeper-cli'}
if examples != MEASUREMENT:
    raise SystemExit(f'graph example drift: {sorted(examples)}')
def strings(value):
    if isinstance(value, str):
        yield value
    elif isinstance(value, dict):
        for v in value.values():
            yield from strings(v)
    elif isinstance(value, list):
        for v in value:
            yield from strings(v)
for crate in ['keeper-graph-protocol', 'keeper-cli']:
    manifest = tomllib.loads((CRATES / crate / 'Cargo.toml').read_text())
    if 'bin' in manifest or 'example' in manifest or any(
            'examples' in pathlib.PurePosixPath(s.replace('\\', '/')).parts for s in strings(manifest)):
        raise SystemExit(f'{crate} declares an example or bin target')
    for path in (CRATES / crate / 'src').rglob('*'):
        if path.is_file() and re.search(rb'examples/|rc_corpus|rc_spawner', path.read_bytes()):
            raise SystemExit(f'shipped source refers to measurement tooling: {path}')

# Story 123.2 (module catalogue). Each rule reads cargo's own resolution; a cargo error
# fails closed (check_output raises).
def plain_tree(package, *extra):
    """`cargo tree` with the given features only (never --all-features)."""
    return subprocess.check_output(['cargo', 'tree', '--manifest-path', str(MANIFEST), '-p', package,
                                    '-e', 'normal,build', '--prefix', 'none', *extra], text=True)

def reject_plain(package, pattern, target='all', extra=()):
    """Check `plain_tree` against `pattern`, skipping the subprocess when the `--all-features`
    superset graph already proves no matching crate is reachable."""
    lines = reachable_nb(GRAPHS[target], package)
    if any(re.match(pattern + r' v', line) for line in lines):
        reject(plain_tree(package, *extra, '--target', target), pattern)


# AC7: keeper-hq's tree does not move. The protocol and the default-feature graph client
# resolve no crate this program adds.
NEW_CRATES = r'(keeper-runtime|keeper-runtime-api|keeper-app-api|keeper-graph-api)'
reject_plain('keeper-graph-protocol', NEW_CRATES)
reject_plain('keeper-graph', NEW_CRATES)
# SR-5: the graph module opens no replica of its own.
reject_plain('keeper-graph', r'(keeper-replica|syncular-client)', extra=('--features', 'module'))
# AC9 (F14): the runtime crates the phones compose register nothing by linker magic.
for target in ['aarch64-apple-ios', 'aarch64-linux-android']:
    for package in ['keeper-runtime-api', 'keeper-app-api', 'keeper-runtime']:
        reject_plain(package, r'(inventory|linkme)', target=target)

# MA-G9, MA-G14: only keeper-runtime mints callers and witnesses. keeper-runtime-api's
# `runtime` feature is enabled by no other member and by no default, and no first-party
# source outside the two runtime crates names its minting module.
RUNTIME_API, RUNTIME = 'keeper-runtime-api', 'keeper-runtime'


def runtime_feature_violations(members):
    found = []
    api = members.get(RUNTIME_API, {})
    if 'runtime' in default_closure(api.get('features', {})):
        found.append('keeper-runtime-api enables `runtime` by default')
    for name, doc in members.items():
        enables = any(isinstance(t.get(RUNTIME_API), dict) and 'runtime' in t[RUNTIME_API].get('features', [])
                      for t in dependency_tables(doc))
        enables = enables or any(v in (RUNTIME_API + '/runtime', RUNTIME_API + '?/runtime')
                                 for values in doc.get('features', {}).values() for v in values)
        if enables and name != RUNTIME:
            found.append(f'{name} enables keeper-runtime-api/runtime')
    return found


_, MEMBER_DOCS = parsed(ROOT_TEXT, MEMBER_TEXT)
violations = runtime_feature_violations(MEMBER_DOCS)
if violations:
    raise SystemExit('; '.join(violations))
for label, mutate in [
    ('a default enabling runtime', lambda d: {**d, RUNTIME_API: {**d[RUNTIME_API], 'features': {
        **d[RUNTIME_API].get('features', {}), 'default': ['runtime']}}}),
    ('keeper-cli enabling runtime', lambda d: {**d, 'keeper-cli': {**d['keeper-cli'], 'dependencies': {
        RUNTIME_API: {'path': '../keeper-runtime-api', 'features': ['runtime']}}}}),
    ('a feature forwarding runtime', lambda d: {**d, 'keeper-graph': {**d['keeper-graph'], 'features': {
        'x': [RUNTIME_API + '/runtime']}}}),
]:
    if not runtime_feature_violations(mutate(MEMBER_DOCS)):
        raise SystemExit(f'runtime feature guard self-test not caught: {label}')
for name, manifest in MEMBER_PATH.items():
    if name in (RUNTIME_API, RUNTIME):
        continue
    for path in manifest.parent.rglob('*.rs'):
        if 'target' not in path.parts and 'runtime_only' in path.read_text():
            raise SystemExit(f'runtime_only named outside keeper-runtime: {path}')

print('graph protocol/worker/core/mobile dependency boundaries and exact 11/6 unsafe inventory passed')
