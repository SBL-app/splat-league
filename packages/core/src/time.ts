import { TZDate } from "@date-fns/tz";
import { addWeeks, endOfWeek } from "date-fns";

export const DEFAULT_TIMEZONE = "Europe/Paris";
export const SCORE_AUTO_VALIDATION_MS = 24 * 3600 * 1000;

export type WeekBounds = { index: number; startsAt: Date; endsAt: Date; isCatchup: boolean };

/** `index` is 1-based; catch-up weeks continue numbering after the regular ones. */
export function buildSeasonWeeks(
  firstMonday: string,
  regularWeeks: number,
  catchupWeeks: 1 | 2,
  tz: string,
): WeekBounds[] {
  if (!Number.isInteger(regularWeeks) || regularWeeks < 1) throw new Error("regularWeeks must be an integer >= 1");
  new Intl.DateTimeFormat("en", { timeZone: tz }); // throws RangeError on invalid timezone
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(firstMonday);
  if (!m) throw new Error(`invalid date: ${firstMonday}`);
  const [y, mo, d] = [Number(m[1]), Number(m[2]), Number(m[3])];
  const first = new TZDate(y, mo - 1, d, tz);
  if (first.getDay() !== 1 || first.getDate() !== d || first.getMonth() !== mo - 1) throw new Error(`not a Monday: ${firstMonday}`);

  return Array.from({ length: regularWeeks + catchupWeeks }, (_, i) => {
    const start = addWeeks(first, i);
    return {
      index: i + 1,
      startsAt: new Date(start.getTime()),
      endsAt: new Date(endOfWeek(start, { weekStartsOn: 1 }).getTime()),
      isCatchup: i >= regularWeeks,
    };
  });
}

export function weekContaining(weeks: readonly WeekBounds[], at: Date): WeekBounds | null {
  return weeks.find((w) => w.startsAt <= at && at <= w.endsAt) ?? null;
}
