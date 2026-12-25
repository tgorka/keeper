/** Test only: one act of a person at a page, drawn by chance. */
import { newElementId } from "../page-model";
import type { PageElement, PageOp, TextElement } from "../types";
import { boxAt, imageAt, type Someone, strokeAt } from "./live-page";
import type { Trial } from "./trial";

export function randomAct(trial: Trial, page: Someone, random: () => number): void {
  const pick = (max: number) => Math.floor(random() * max);
  const one = <T>(all: readonly T[]): T | undefined => all[pick(all.length)];
  const { model } = page;
  const { doc } = model;
  const all = [...doc.elements.values()];
  // A few things are in everybody's hands.
  const target = one<PageElement>(random() < 0.6 ? all.slice(0, 4) : all);
  const box = all.find((it): it is TextElement => it.type === "text");
  const band = one(doc.bands)?.id ?? "";
  const apply = (name: string, op: PageOp) => page.do(name, op);
  const roll = pick(100);
  if (roll < 32) {
    const points = [0, 0, ...Array.from({ length: 6 + pick(30) }, () => pick(200) - 100)];
    if (points.length % 2 === 1) points.push(0);
    const made = strokeAt(newElementId(), band, points, pick(11000) / 10, pick(400) / 10);
    apply("write", { kind: "add", elements: [made] });
  } else if (roll < 36) {
    const made = imageAt(newElementId(), band, `assets/${pick(1e6)}.png`);
    apply("picture", { kind: "add", elements: [made] });
  } else if (roll < 39 || (box === undefined && roll < 55)) {
    const made = boxAt(newElementId(), band, "one <b>two</b> &amp; three");
    apply("box", { kind: "add", elements: [made] });
  } else if (roll < 58 && box !== undefined) {
    page.type(box.id, trial.ledger.fresh(1), random() < 0.5 ? undefined : pick(6));
  } else if (roll < 74 && target !== undefined) {
    const next = { ...target, band: random() < 0.4 ? band : target.band, x: pick(11000) / 10 };
    apply("move", { kind: "replace", elements: [next] });
  } else if (roll < 79 && target !== undefined) {
    apply("remove", { kind: "remove", ids: [target.id] });
  } else if (roll < 87) {
    apply("room", { kind: "room", before: random() < 0.2 ? null : band, count: 1 + pick(3) });
  } else if (roll < 90) {
    const bands = doc.bands.filter(() => random() < 0.3).map(({ id }) => id);
    apply("close", { kind: "close", bands });
  } else if (roll < 96) {
    page.act("undo", () => model.undo());
  } else {
    page.act("redo", () => model.redo());
  }
}
