import { describe, expect, it } from "vitest";
import { canRequestPostpone, resolveDeadline } from "./postpone";

const ok = { used: 0, pending: 0 };
const over = { used: 2, pending: 0 };

describe("canRequestPostpone", () => {
  it("refuse si un report est déjà en attente", () => {
    expect(canRequestPostpone({ used: 1, pending: 1 }, "regular")).toBe(false);
  });
  it("refuse si le quota est atteint", () => {
    expect(canRequestPostpone({ used: 2, pending: 0 }, "regular")).toBe(false);
  });
  it("accepte sous le quota sans pending", () => {
    expect(canRequestPostpone({ used: 1, pending: 0 }, "regular")).toBe(true);
  });
  it("refuse toute demande sur un match de playoffs", () => {
    expect(canRequestPostpone(ok, "playoff")).toBe(false);
  });
});

describe("resolveDeadline", () => {
  const base = { kind: "regular" as const, scheduled: false, inCatchup: false, a: ok, b: ok };
  it("match de playoffs non joué -> staff (forfait d'une équipe), jamais de report", () => {
    expect(resolveDeadline({ ...base, kind: "playoff" })).toEqual({ kind: "staff_decision", reason: "PLAYOFF_NOT_PLAYED" });
  });
  it("rattrapage non joué -> staff", () => {
    expect(resolveDeadline({ ...base, inCatchup: true, scheduled: true, a: over })).toEqual({
      kind: "staff_decision",
      reason: "CATCHUP_NOT_PLAYED",
    });
  });
  it("planifié non joué -> staff", () => {
    expect(resolveDeadline({ ...base, scheduled: true, a: over })).toEqual({
      kind: "staff_decision",
      reason: "SCHEDULED_NOT_PLAYED",
    });
  });
  it("aucune équipe hors quota -> auto report", () => {
    expect(resolveDeadline(base)).toEqual({ kind: "auto_postpone" });
  });
  it("A hors quota -> forfait A", () => {
    expect(resolveDeadline({ ...base, a: over })).toEqual({ kind: "forfeit", loser: "A" });
  });
  it("B hors quota -> forfait B", () => {
    expect(resolveDeadline({ ...base, b: over })).toEqual({ kind: "forfeit", loser: "B" });
  });
  it("les deux hors quota -> staff", () => {
    expect(resolveDeadline({ ...base, a: over, b: over })).toEqual({
      kind: "staff_decision",
      reason: "BOTH_OVER_QUOTA",
    });
  });
});
