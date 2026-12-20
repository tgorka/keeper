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
  hasRefusedChar,
  isDomainName,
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
  it("reads back for any domain name and any id, unless the id holds a refused character", () => {
    const wide = ["ż", "日", "\u{1F30A}", "\uFFFD", "\uFEFF"];
    let seed = 7;
    const next = () => {
      seed = (seed * 1_103_515_245 + 12_345) % 2_147_483_648;
      return seed;
    };
    const id = () =>
      Array.from({ length: 1 + (next() % 8) }, () =>
        next() % 4 === 0 ? wide[next() % wide.length] : String.fromCharCode(next() % 128),
      ).join("");
    const letters = "abcdefghijklmnopqrstuvwxyz";
    const tail = `${letters}0123456789`;
    const domain = () =>
      letters[next() % 26] +
      Array.from({ length: 2 + (next() % 54) }, () => tail[next() % tail.length]).join("");
    let accepted = 0;
    let refused = 0;
    for (let i = 0; i < 2000; i += 1) {
      const name = domain();
      const node = id();
      const read = parseKeeperLink(nodeLink(name, node));
      if (hasRefusedChar(node)) {
        refused += 1;
        expect(read).toBeNull();
      } else {
        accepted += 1;
        expect(read).toEqual({ kind: "node", domain: name, node });
      }
    }
    expect(accepted).toBeGreaterThan(200);
    expect(refused).toBeGreaterThan(200);
  });

  it("refuses a focus nested however deep, without recursing", () => {
    let link = viewLink("v", nodeLink("tgdrive", "x"));
    expect(parseKeeperLink(link)).not.toBeNull();
    while (link.length <= 8192) {
      expect(parseKeeperLink(`keeper://view/v?focus=${link}`)).toBeNull();
      link = viewLink("v", link);
      expect(parseKeeperLink(link)).toBeNull();
    }
  });

  it("names a domain as the Rust grammar does", () => {
    expect(["tgdrive", "abc", `a${"b".repeat(55)}`].map(isDomainName)).toEqual([true, true, true]);
    expect(
      ["tg", "1abc", "TGDRIVE", "tg drive", "..", `a${"b".repeat(56)}`].map(isDomainName),
    ).toEqual([false, false, false, false, false, false]);
  });

  it("encodes all but the unreserved bytes, uppercase", () => {
    expect(encodeSegment("a-._~ b/ż")).toBe("a-._~%20b%2F%C5%BC");
  });
});
