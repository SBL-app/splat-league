import { describe, expect, test } from "vitest";
import { identifyPlayer, type RosterPlayer } from "./identify";

const at = new Date("2027-01-06T20:00:00Z");
const before = new Date("2027-01-01T00:00:00Z");
const after = new Date("2027-01-10T00:00:00Z");
const player = (userId: string, nplnId: string | null, ...names: [string, Date][]): RosterPlayer => ({
  userId,
  nplnId,
  names: names.map(([name, validFrom]) => ({ name, validFrom })),
});

describe("identifyPlayer", () => {
  test("l'id npln connu fait foi, même si le pseudo a changé sans être déclaré", () => {
    const roster = [player("u1", "n1", ["Ancien#1", before]), player("u2", null, ["Nouveau#1", before])];
    expect(identifyPlayer({ nplnId: "n1", name: "Nouveau#1" }, roster, at)).toEqual({ userId: "u1" });
  });

  test("pseudo sans ambiguïté → identifié et id npln à rattacher", () => {
    const roster = [player("u1", null, ["Squid#1", before]), player("u2", null, ["Octo#2", before])];
    expect(identifyPlayer({ nplnId: "n2", name: "Octo#2" }, roster, at)).toEqual({ userId: "u2", bindNpln: true });
  });

  test("pseudo daté : le pseudo en vigueur à la date de la partie compte, pas un pseudo futur", () => {
    const roster = [player("u1", null, ["Vieux#1", before], ["Futur#1", after])];
    expect(identifyPlayer({ nplnId: "n1", name: "Vieux#1" }, roster, at)).toEqual({ userId: "u1", bindNpln: true });
    expect(identifyPlayer({ nplnId: "n1", name: "Futur#1" }, roster, at)).toBeNull();
  });

  test("pseudo ambigu → non identifié, rien à rattacher", () => {
    const roster = [player("u1", null, ["Same#1", before]), player("u2", null, ["Same#1", before])];
    expect(identifyPlayer({ nplnId: "n3", name: "Same#1" }, roster, at)).toBeNull();
  });

  test("pseudo d'un joueur déjà rattaché à un autre id npln → non identifié", () => {
    const roster = [player("u1", "n1", ["Squid#1", before])];
    expect(identifyPlayer({ nplnId: "n9", name: "Squid#1" }, roster, at)).toBeNull();
  });

  test("inconnu → null", () => {
    expect(identifyPlayer({ nplnId: "n9", name: "X#9" }, [player("u1", null, ["Squid#1", before])], at)).toBeNull();
  });
});
