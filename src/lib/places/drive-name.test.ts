import { expect, it } from "vitest";
import { driveName } from "./drive-name";

const main = (domain: string) => ({ domain, drive: "main" });

it("calls a drive by its domain, and adds its own name only where a domain has several", () => {
  const here = [main("tgdrive"), main("neuradrive"), { domain: "tgdrive", drive: "archive" }];
  expect(here.map((one) => driveName(one, here))).toEqual([
    "tgdrive, main",
    "neuradrive",
    "tgdrive, archive",
  ]);
  const each = [main("tgdrive"), main("neuradrive")];
  expect(each.map((one) => driveName(one, each))).toEqual(["tgdrive", "neuradrive"]);
  // One that is not in the list yet is still named, and told from the other of its domain.
  expect(driveName({ domain: "tgdrive", drive: "archive" }, each)).toBe("tgdrive, archive");
  expect(driveName(main("makidrive"), [])).toBe("makidrive");
});
