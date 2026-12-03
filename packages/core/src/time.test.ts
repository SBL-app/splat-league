import { describe, expect, test } from "vitest";
import { buildSeasonWeeks, weekContaining, DEFAULT_TIMEZONE, SCORE_AUTO_VALIDATION_MS } from "./time";

const iso = (d: Date) => d.toISOString();

describe("time", () => {
  test("constantes", () => {
    expect(DEFAULT_TIMEZONE).toBe("Europe/Paris");
    expect(SCORE_AUTO_VALIDATION_MS).toBe(86_400_000);
  });

  test("semaine 1 commence lundi 00:00 Paris (UTC 23:00 dimanche en hiver)", () => {
    const w1 = buildSeasonWeeks("2027-01-04", 3, 1, "Europe/Paris")[0]!;
    expect(w1.index).toBe(1);
    expect(iso(w1.startsAt)).toBe("2027-01-03T23:00:00.000Z");
    expect(iso(w1.endsAt)).toBe("2027-01-10T22:59:59.999Z");
    expect(w1.isCatchup).toBe(false);
  });

  test("semaine traversant le passage à l'heure d'été (2027-03-28) : fin dimanche 23:59:59.999 Paris, suivante lundi 00:00 Paris", () => {
    const weeks = buildSeasonWeeks("2027-03-22", 2, 1, "Europe/Paris");
    expect(iso(weeks[0]!.startsAt)).toBe("2027-03-21T23:00:00.000Z");
    expect(iso(weeks[0]!.endsAt)).toBe("2027-03-28T21:59:59.999Z"); // dim 23:59:59.999 CEST
    expect(iso(weeks[1]!.startsAt)).toBe("2027-03-28T22:00:00.000Z"); // lun 00:00 CEST
  });

  test("rattrapage: regularWeeks=5, catchup=2 → 7 semaines, 2 dernières isCatchup", () => {
    const weeks = buildSeasonWeeks("2027-01-04", 5, 2, "Europe/Paris");
    expect(weeks).toHaveLength(7);
    expect(weeks.map((w) => w.index)).toEqual([1, 2, 3, 4, 5, 6, 7]);
    expect(weeks.map((w) => w.isCatchup)).toEqual([false, false, false, false, false, true, true]);
  });

  test("firstMonday pas un lundi → throw", () => {
    expect(() => buildSeasonWeeks("2027-01-05", 3, 1, "Europe/Paris")).toThrow();
    expect(() => buildSeasonWeeks("n'importe quoi", 3, 1, "Europe/Paris")).toThrow();
  });

  test("regularWeeks invalide ou fuseau invalide → throw", () => {
    expect(() => buildSeasonWeeks("2027-01-04", 0, 1, "Europe/Paris")).toThrow();
    expect(() => buildSeasonWeeks("2027-01-04", 1.5, 1, "Europe/Paris")).toThrow();
    expect(() => buildSeasonWeeks("2027-01-04", 3, 1, "Mars/Olympus")).toThrow();
  });

  test("mois invalide (2027-13-03, lundi en 2028 après débordement) → throw", () => {
    expect(() => buildSeasonWeeks("2027-13-03", 3, 1, "Europe/Paris")).toThrow();
  });

  test("weekContaining: bornes incluses, hors saison → null", () => {
    const weeks = buildSeasonWeeks("2027-01-04", 2, 1, "Europe/Paris");
    expect(weekContaining(weeks, weeks[1]!.startsAt)?.index).toBe(2);
    expect(weekContaining(weeks, weeks[0]!.endsAt)?.index).toBe(1);
    expect(weekContaining(weeks, new Date("2027-01-03T22:59:59.999Z"))).toBeNull();
    expect(weekContaining(weeks, new Date(weeks[2]!.endsAt.getTime() + 1))).toBeNull();
  });
});
