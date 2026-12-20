/**
 * The grammar's twin against the shared vectors (E01-REQ-16): every entry of
 * `syncular/link.vectors.json` — read from the repository, never copied — passes here as it does in
 * `keeper-link-api`'s tests.
 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import {
  encodeSegment,
  isNewForm,
  type KeeperLinkTarget,
  nodeLink,
  parseKeeperLink,
  pathLink,
  viewLink,
} from "./keeper-link";

const FIXTURE = resolve(import.meta.dirname, "../../../syncular/link.vectors.json");

interface Accept {
  why: string;
  link: string;
  target: KeeperLinkTarget;
  family?: string;
  voice?: string | null;
}

interface Refuse {
  why: string;
  link: string;
}

interface Builder {
  builder: "node_link" | "path_link" | "view_link";
  args: [string, string | null];
  link: string;
}

const VECTORS = JSON.parse(readFileSync(FIXTURE, "utf8")) as {
  accept: Accept[];
  refuse: Refuse[];
  builders: Builder[];
};

describe("keeper:// grammar (shared vectors)", () => {
  it("holds the hand-written groups", () => {
    expect(VECTORS.accept.length).toBeGreaterThanOrEqual(30);
    expect(VECTORS.refuse.length).toBeGreaterThanOrEqual(40);
    expect(VECTORS.builders.length).toBeGreaterThanOrEqual(8);
  });

  it.each(VECTORS.accept.map((entry) => [entry.why, entry] as const))("accepts: %s", (_, entry) => {
    expect(parseKeeperLink(entry.link)).toEqual(entry.target);
    expect(isNewForm(entry.link)).toBe(entry.target.kind !== "app_link");
  });

  it.each(VECTORS.refuse.map((entry) => [entry.why, entry] as const))("refuses: %s", (_, entry) => {
    expect(parseKeeperLink(entry.link)).toBeNull();
  });

  it.each(
    VECTORS.builders.map((entry) => [entry.link, entry] as const),
  )("builds %s", (_, entry) => {
    const [first, second] = entry.args;
    const built =
      entry.builder === "node_link"
        ? nodeLink(first, second ?? "")
        : entry.builder === "path_link"
          ? pathLink(first, second ?? "")
          : viewLink(first, second);
    expect(built).toBe(entry.link);
    expect(parseKeeperLink(built)).not.toBeNull();
  });
});

describe("nodeLink", () => {
  it("reads back any non-empty strings", () => {
    const alphabet = ["a", "Z", "0", "/", "?", "#", "%", " ", ":", "ż", "日", "\u{1F30A}", "�"];
    let seed = 7;
    const next = () => {
      seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
      return seed;
    };
    const word = () =>
      Array.from({ length: 1 + (next() % 8) }, () => alphabet[next() % alphabet.length]).join("");
    for (let i = 0; i < 500; i += 1) {
      const domain = word();
      const node = word();
      expect(parseKeeperLink(nodeLink(domain, node))).toEqual({ kind: "node", domain, node });
    }
  });

  it("encodes all but the unreserved bytes, uppercase", () => {
    expect(encodeSegment("a-._~ b/ż")).toBe("a-._~%20b%2F%C5%BC");
  });
});
