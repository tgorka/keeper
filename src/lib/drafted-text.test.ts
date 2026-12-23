import { describe, expect, it } from "vitest";
import { linkHosts, mentions, neverACommand } from "./drafted-text";

describe("linkHosts", () => {
  it.each([
    ["see https://example.org/a?b=c.", ["example.org"]],
    // A name before an `@` is no host, and a host of other letters is spelled out.
    ["https://example.org@evil.test/x", ["evil.test"]],
    ["https://exаmple.org", ["xn--exmple-4nf.org"]],
    [
      "www.example.com, then example.org and docs.example.net/path!",
      ["www.example.com", "example.org", "docs.example.net"],
    ],
    ["mailto:ana@example.org", ["mailto"]],
    ["javascript:alert(1)", ["javascript"]],
    ["[here](https://example.org/x)", ["example.org"]],
    ["twice https://a.test and http://a.test/2", ["a.test"]],
    ["src/main.rs, README.md, e.g. this, v1.2.3, 3.14", []],
    ["nothing at all", []],
  ])("%s", (text, hosts) => {
    expect(linkHosts(text)).toEqual(hosts);
  });
});

describe("a text as long as one may be", () => {
  it.each(["a+", "!", "a.", "-", "@", "https://a/!", "a:/"])("of %j is read at once", (piece) => {
    const text = `https://example.org/${piece.repeat(Math.floor(16_000 / piece.length))}x`;
    const begun = performance.now();
    linkHosts(text);
    linkHosts(text.slice(20));
    mentions(text);
    expect(performance.now() - begun).toBeLessThan(400);
  });
});

describe("mentions", () => {
  it.each([
    ["@ana:example.org and (@zoë), then @zoë.", [], ["@ana:example.org", "@zoë"]],
    ["<@U123> and <!subteam^S1>", [], ["<@U123>", "<!subteam^S1>"]],
    ["write to ana@example.org, or an @ alone", [], []],
    // A room is called by the word, whatever stands before it and in any letters.
    [".@room -@ana x@everyone", ["@room", "@everyone"], ["@ana"]],
    ["@Room @ROOM <!channel> <!Channel|all of you> @channel", ["@room", "@channel"], []],
    ["@roomies, @allan", [], ["@roomies", "@allan"]],
  ])("%s", (text, everybody, others) => {
    expect(mentions(text)).toEqual({ everybody, others });
  });
});

describe("neverACommand", () => {
  it.each([
    ["/leave", "//leave"],
    [" /me waves ", "//me waves"],
    ["//etc", "///etc"],
    ["/", "//"],
    // More than one line is never a command, and is not unescaped either.
    ["/leave\nor stay", "/leave\nor stay"],
    ["the /leave command", "the /leave command"],
    ["plain", "plain"],
  ])("%j", (text, sent) => {
    expect(neverACommand(text)).toBe(sent);
  });
});
