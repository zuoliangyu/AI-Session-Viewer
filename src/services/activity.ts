import type { DailyTokenEntry } from "../types";

/** Columns of the activity map: a full year plus the current week. */
export const ACTIVITY_WEEKS = 53;
const DAY_MS = 86_400_000;

export interface ActivityDay {
  date: string;
  /** 0 = nothing recorded; 1–4 = quartile among the days with requests. */
  level: number;
  requests: number;
  entry: DailyTokenEntry | null;
}

export interface Activity {
  /** Columns, oldest first; each starts on Monday. The last one ends today. */
  weeks: ActivityDay[][];
  /** Days with requests up to today or, while today has none, yesterday. */
  currentStreak: number;
  longestStreak: number;
  /** 0 = Monday … 6 = Sunday, by total requests; null without data. */
  busiestWeekday: number | null;
}

// Calendar days are handled as UTC midnights: the backend already assigned
// each request to a day in the user's zone, and UTC has no daylight saving.
const toDay = (date: string) => Date.parse(`${date}T00:00:00Z`) / DAY_MS;
const toDate = (day: number) => new Date(day * DAY_MS).toISOString().slice(0, 10);
/** 0 = Monday; 1970-01-01 was a Thursday. */
export const weekdayOf = (date: string) => (((toDay(date) + 3) % 7) + 7) % 7;

/** Upper bounds of the first three quartiles of `values`. */
function quartiles(values: number[]): number[] {
  const sorted = [...values].sort((a, b) => a - b);
  return [0.25, 0.5, 0.75].map((q) => sorted[Math.max(0, Math.ceil(sorted.length * q) - 1)]);
}

/** `today` is the current date in the zone that `days` are bucketed in. */
export function buildActivity(days: DailyTokenEntry[], today: string): Activity {
  const todayDay = toDay(today);
  const active = new Map<number, DailyTokenEntry>();
  for (const entry of days) {
    const day = toDay(entry.date);
    if (entry.messageCount > 0 && day <= todayDay) active.set(day, entry);
  }

  const firstDay = todayDay - weekdayOf(today) - (ACTIVITY_WEEKS - 1) * 7;
  const shown = [...active].filter(([day]) => day >= firstDay).map(([, entry]) => entry.messageCount);
  const bounds = shown.length > 0 ? quartiles(shown) : [];
  const weeks: ActivityDay[][] = [];
  for (let day = firstDay; day <= todayDay; day++) {
    if ((day - firstDay) % 7 === 0) weeks.push([]);
    const entry = active.get(day) ?? null;
    const requests = entry?.messageCount ?? 0;
    weeks[weeks.length - 1].push({
      date: toDate(day),
      requests,
      entry,
      level: requests > 0 ? 1 + bounds.filter((bound) => requests > bound).length : 0,
    });
  }

  let longestStreak = 0;
  const byWeekday = new Array<number>(7).fill(0);
  for (const [day, entry] of active) {
    byWeekday[weekdayOf(entry.date)] += entry.messageCount;
    if (active.has(day - 1)) continue;
    let length = 1;
    while (active.has(day + length)) length++;
    longestStreak = Math.max(longestStreak, length);
  }
  let currentStreak = 0;
  const end = active.has(todayDay) ? todayDay : todayDay - 1;
  while (active.has(end - currentStreak)) currentStreak++;

  return {
    weeks,
    currentStreak,
    longestStreak,
    busiestWeekday: active.size > 0 ? byWeekday.indexOf(Math.max(...byWeekday)) : null,
  };
}
