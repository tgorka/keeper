import { spawnSync } from "node:child_process";
import { chmodSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

// scripts/attach-release-companion.sh against a fake `gh` on PATH. The fake
// keeps the release in files (draft flag, assets), answers the three calls
// the script makes — `release view`, `api` GET/DELETE of the release and its
// assets, `release upload` — through the real `jq` with the script's own
// expressions, and logs every call, so each case asserts on what would have
// been changed on GitHub.

const SCRIPT = join(process.cwd(), "scripts/attach-release-companion.sh");

const FAKE_GH = `#!/usr/bin/env bash
set -euo pipefail
s="$FAKE_GH_STATE"
printf '%s\\n' "$*" >> "$s/log"
jqexpr=""
args=("$@")
for ((i = 0; i < \${#args[@]}; i++)); do
  if [ "\${args[$i]}" = --jq ]; then jqexpr="\${args[$((i + 1))]}"; fi
done
release_json() {
  local assets
  assets="$(awk -F'\\t' 'NF { printf "%s{\\"id\\":%s,\\"name\\":\\"%s\\"}", (n++ ? "," : ""), $1, $2 }' "$s/assets")"
  printf '{"databaseId":42,"isDraft":%s,"draft":%s,"assets":[%s]}' "$(cat "$s/draft")" "$(cat "$s/draft")" "$assets"
}
case "$1 $2" in
  "release view")
    case "$(cat "$s/view")" in
      missing) echo "release not found" >&2; exit 1 ;;
      hang) sleep 1000; exit 0 ;;
    esac
    release_json | jq -r "$jqexpr" ;;
  "api repos/{owner}/{repo}/releases/42")
    reads=$(($(cat "$s/reads") + 1)); echo "$reads" > "$s/reads"
    if [ -s "$s/publish_at" ] && [ "$reads" -ge "$(cat "$s/publish_at")" ]; then echo false > "$s/draft"; fi
    release_json | jq -r "$jqexpr" ;;
  "api -X")
    id="\${4##*/}"
    awk -F'\\t' -v id="$id" '$1 != id' "$s/assets" > "$s/assets.new"; mv "$s/assets.new" "$s/assets" ;;
  "release upload")
    name="$(basename "$4")"
    if awk -F'\\t' -v n="$name" '$2 == n { f = 1 } END { exit !f }' "$s/assets"; then
      echo "asset under the same name already exists: [$name]" >&2; exit 1
    fi
    next=$(($(cat "$s/next_id") + 1)); echo "$next" > "$s/next_id"
    printf '%s\\t%s\\n' "$next" "$name" >> "$s/assets" ;;
  *) echo "fake gh: unexpected call: $*" >&2; exit 64 ;;
esac
`;

let dir: string;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "attach-companion-"));
  const bin = join(dir, "bin");
  spawnSync("mkdir", [bin, join(dir, "state"), join(dir, "work")]);
  writeFileSync(join(bin, "gh"), FAKE_GH);
  chmodSync(join(bin, "gh"), 0o755);
  state({
    view: "draft",
    draft: "true",
    assets: "",
    reads: "0",
    next_id: "100",
    publish_at: "",
    log: "",
  });
  writeFileSync(join(dir, "work", "keeper-cli-x"), "binary\n");
  writeFileSync(join(dir, "work", "keeper-cli-x.sha256"), "abc  keeper-cli-x\n");
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

function state(files: Record<string, string>): void {
  for (const [name, body] of Object.entries(files)) {
    writeFileSync(join(dir, "state", name), body === "" ? "" : `${body}\n`);
  }
}

function read(name: string): string {
  return readFileSync(join(dir, "state", name), "utf8");
}

function attach(env: Record<string, string> = {}) {
  const started = Date.now();
  const r = spawnSync("bash", [SCRIPT, "v9.9.9", "keeper-cli-x", "keeper-cli-x.sha256"], {
    cwd: join(dir, "work"),
    encoding: "utf8",
    timeout: 60_000,
    env: {
      ...process.env,
      PATH: `${join(dir, "bin")}:${process.env.PATH}`,
      FAKE_GH_STATE: join(dir, "state"),
      ATTACH_WAIT_SECONDS: "5",
      ATTACH_POLL_SECONDS: "1",
      ...env,
    },
  });
  return { ...r, seconds: (Date.now() - started) / 1000, out: `${r.stdout}${r.stderr}` };
}

/** The calls that would change the release on GitHub, in order. */
const mutations = () =>
  read("log")
    .split("\n")
    .filter((c) => c.startsWith("release upload") || c.includes("DELETE"));

describe("attach-release-companion.sh", () => {
  it("uploads both files to a draft without --clobber", () => {
    const r = attach();
    expect(r.status, r.out).toBe(0);
    expect(read("assets")).toBe("101\tkeeper-cli-x\n102\tkeeper-cli-x.sha256\n");
    expect(read("log")).not.toContain("--clobber");
  });

  it("replaces an asset an earlier run left on the draft, by its id", () => {
    state({ assets: "7\tkeeper-cli-x" });
    const r = attach();
    expect(r.status, r.out).toBe(0);
    expect(mutations()).toEqual([
      "api -X DELETE repos/{owner}/{repo}/releases/assets/7",
      "release upload v9.9.9 keeper-cli-x",
      "release upload v9.9.9 keeper-cli-x.sha256",
    ]);
    expect(read("assets")).toBe("101\tkeeper-cli-x\n102\tkeeper-cli-x.sha256\n");
  });

  it("deletes and uploads nothing when published between the draft check and the upload", () => {
    // `release view` saw a draft; it is published before the first per-file read.
    state({ assets: "7\tkeeper-cli-x", publish_at: "1" });
    const r = attach();
    expect(r.status).toBe(1);
    expect(r.out).toContain("no longer a draft");
    expect(mutations()).toEqual([]);
    expect(read("assets")).toBe("7\tkeeper-cli-x\n");
  });

  it("does not upload when published between the delete and the upload", () => {
    state({ assets: "7\tkeeper-cli-x", publish_at: "2" });
    const r = attach();
    expect(r.status).toBe(1);
    expect(r.out).toContain("stopped before uploading keeper-cli-x");
    expect(mutations()).toEqual(["api -X DELETE repos/{owner}/{repo}/releases/assets/7"]);
  });

  it("stops before the second file when published after the first", () => {
    state({ publish_at: "2" });
    const r = attach();
    expect(r.status).toBe(1);
    expect(mutations()).toEqual(["release upload v9.9.9 keeper-cli-x"]);
  });

  it("refuses a release that is not a draft", () => {
    state({ draft: "false" });
    const r = attach();
    expect(r.status).toBe(1);
    expect(r.out).toContain("is not a draft");
    expect(mutations()).toEqual([]);
  });

  it("gives up at the deadline when no release appears", () => {
    state({ view: "missing" });
    const r = attach({ ATTACH_WAIT_SECONDS: "3" });
    expect(r.status).toBe(1);
    expect(r.out).toContain("no release for v9.9.9 within 3s");
    expect(r.out).toContain("release not found");
    expect(r.seconds).toBeLessThan(5.5);
    expect(mutations()).toEqual([]);
  }, 20_000);

  it("honours the deadline when gh hangs", () => {
    state({ view: "hang" });
    const r = attach({ ATTACH_WAIT_SECONDS: "3", ATTACH_GH_TIMEOUT: "600" });
    expect(r.status).toBe(1);
    expect(r.out).toContain("no release for v9.9.9 within 3s");
    expect(r.seconds).toBeLessThan(5.5);
    expect(mutations()).toEqual([]);
  }, 20_000);
});
