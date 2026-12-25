import { expect, it } from "vitest";
import { newPageText } from "../format";
import { createPageModel } from "../page-model";
import { boxAt, Ledger, strokeAt } from "./live-page";

it("the ledger still sees a tear, and accepts only what the rule allows", () => {
  const ledger = new Ledger();
  const m = createPageModel(newPageText({ title: "x", template: "ruled", bands: 2 }));
  const band = m.doc.bands[0].id;
  const act = (op: never) => {
    const b = m.doc;
    m.apply(op);
    ledger.note("x", b, m.doc);
  };
  const g = ledger.fresh(2);
  act({
    kind: "add",
    elements: [strokeAt("s123456789", band), boxAt("t123456789", band, g)],
  } as never);
  expect(ledger.losses(m.text)).toEqual([]);
  const tear = (from: string, to: string) => {
    const t = m.text.replace(from, to);
    expect(t).not.toBe(m.text);
    return ledger.losses(t).join("|");
  };
  expect(tear('"/></svg>', '<section id="zz">\n</section>\n"/></svg>')).toMatch(/torn/);
  expect(tear("</svg>\n", `</svg>${g[0]}\n`)).toMatch(/torn/);
  expect(tear("</svg>\n", "</svg>25-98\n")).toMatch(/torn/);
  expect(tear("</svg>\n", '</svg> class="t" data-r="2" style="left:5px"\n')).toBe("");
  act({ kind: "remove", ids: ["t123456789"] } as never);
  expect(tear("</svg>\n", `</svg>${g[0]}\n`)).toBe("");
  expect(tear("</svg>\n", `</svg>${g[0]} \n`)).toBe("");
  expect(tear("</svg>\n", `</svg>${g[0]}x\n`)).toMatch(/torn/);
});
