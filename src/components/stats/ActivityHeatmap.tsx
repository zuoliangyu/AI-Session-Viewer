import { useEffect, useId, useMemo, useRef, useState, type KeyboardEvent } from "react";
import { useTranslation } from "react-i18next";
import { getLanguage } from "../../i18n/index.js";
import type { DailyTokenEntry } from "../../types";
import { buildActivity, weekdayOf, type ActivityDay } from "../../services/activity";
import { formatDateOnly } from "../../utils/dateTime";
import { formatCost, formatTokens } from "../../utils/format";

const CELL = 12;
const STEP = 14;
const LABEL_WIDTH = 36;
const HEADER_HEIGHT = 16;
/** Tooltip box, used to keep it inside the chart. */
const TIP_WIDTH = 190;

const dateFormat = (options: Intl.DateTimeFormatOptions) =>
  new Intl.DateTimeFormat(getLanguage(), { ...options, timeZone: "UTC" });

/**
 * One cell per day of the last 53 weeks, shaded by quartile of requests, plus
 * streaks and the busiest weekday. The days are already bucketed in the user's
 * time zone. The grid is one tab stop; arrow keys move between days.
 */
export function ActivityHeatmap({ days, timeZone }: { days: DailyTokenEntry[]; timeZone: string }) {
  const { t, i18n } = useTranslation();
  const today = formatDateOnly(new Date(), timeZone);
  const activity = useMemo(() => buildActivity(days, today), [days, today]);
  const { weeks } = activity;
  const scrollRef = useRef<HTMLDivElement>(null);
  const gridRef = useRef<SVGSVGElement>(null);
  const [position, setPosition] = useState<[week: number, day: number]>(() => [weeks.length - 1, weekdayOf(today)]);
  const [shown, setShown] = useState<{ week: number; day: number; left: number } | null>(null);
  const titleId = useId();

  // On narrow screens the current week is what matters, not a year ago.
  useEffect(() => {
    if (scrollRef.current) scrollRef.current.scrollLeft = scrollRef.current.scrollWidth;
  }, []);

  const { weekdays, months, describe } = useMemo(() => {
    const fullDate = dateFormat({ year: "numeric", month: "long", day: "numeric", weekday: "long" });
    const month = dateFormat({ month: "short" });
    return {
      // 2024-01-01 was a Monday.
      weekdays: Array.from({ length: 7 }, (_, day) => new Date(Date.UTC(2024, 0, 1 + day))),
      // A label where a month begins, unless the next one would touch it.
      months: weeks.flatMap((week, index) => {
        const first = week[0].date;
        if (index > 0 && weeks[index - 1][0].date.slice(0, 7) === first.slice(0, 7)) return [];
        const next = weeks[index + 2]?.[0].date;
        if (index === 0 && next && next.slice(0, 7) !== first.slice(0, 7)) return [];
        return [{ index, label: month.format(new Date(first)) }];
      }),
      describe: (day: ActivityDay) => fullDate.format(new Date(day.date)),
    };
  }, [weeks, i18n.resolvedLanguage]);
  const weekdayName = (day: number, weekday: "short" | "long") => dateFormat({ weekday }).format(weekdays[day]);

  const detail = (day: ActivityDay) => {
    if (!day.entry) return t("无记录");
    const models = Object.keys(day.entry.tokensByModel);
    const unpriced = models.length > 0 && models.every((model) => day.entry!.unpricedModels.includes(model));
    const cost = unpriced ? t("未定价") : formatCost(day.entry.costUsd) + (day.entry.unpricedModels.length > 0 ? t("（含未定价用量）") : "");
    return t("{{requests}} 次请求 · {{tokens}} Token · {{cost}}", {
      requests: day.requests.toLocaleString(), tokens: formatTokens(day.entry.totalTokens), cost,
    });
  };

  const show = (week: number, day: number) => {
    const scroller = scrollRef.current;
    const x = LABEL_WIDTH + week * STEP + CELL / 2 - (scroller?.scrollLeft ?? 0);
    const left = Math.max(0, Math.min(x - TIP_WIDTH / 2, (scroller?.clientWidth ?? 0) - TIP_WIDTH));
    setShown({ week, day, left });
  };

  const moveFocus = (event: KeyboardEvent) => {
    let [week, day] = position;
    if (event.key === "ArrowLeft") week -= 1;
    else if (event.key === "ArrowRight") week += 1;
    else if (event.key === "ArrowUp") day -= 1;
    else if (event.key === "ArrowDown") day += 1;
    else if (event.key === "Home") week = 0;
    else if (event.key === "End") week = weeks.length - 1;
    else return;
    event.preventDefault();
    // Moving past either end of a week continues in the neighbouring one.
    if (day < 0) { day = 6; week -= 1; }
    if (day > 6) { day = 0; week += 1; }
    if (week < 0 || week >= weeks.length) return;
    day = Math.min(day, weeks[week].length - 1);
    setPosition([week, day]);
    gridRef.current?.querySelector<SVGGElement>(`[data-cell="${week}-${day}"]`)?.focus();
  };

  const stats = [
    { label: t("当前连续"), value: t("{{n}} 天", { n: activity.currentStreak }) },
    { label: t("最长连续"), value: t("{{n}} 天", { n: activity.longestStreak }) },
    { label: t("最活跃星期"), value: activity.busiestWeekday === null ? "—" : weekdayName(activity.busiestWeekday, "long") },
  ];
  const shownDay = shown && weeks[shown.week]?.[shown.day];

  return (
    <section className="mb-4 rounded-lg border border-border bg-card p-4" aria-labelledby={titleId}>
      <div className="mb-3 flex flex-wrap items-start justify-between gap-x-6 gap-y-3">
        <div>
          <h2 id={titleId} className="text-sm font-medium">{t("活跃热力图")}</h2>
          <p className="mt-1 text-xs text-muted-foreground">{t("近 53 周每日请求数（{{zone}}），不受上方时间范围影响", { zone: timeZone })}</p>
        </div>
        <dl className="flex gap-5">
          {stats.map(({ label, value }) => (
            <div key={label}>
              <dt className="text-[11px] text-muted-foreground">{label}</dt>
              <dd className="text-sm font-semibold">{value}</dd>
            </div>
          ))}
        </dl>
      </div>

      <div className="relative">
        <div ref={scrollRef} className="overflow-x-auto pb-1" onScroll={() => { if (shown) show(shown.week, shown.day); }}>
          <svg
            ref={gridRef}
            role="grid"
            aria-labelledby={titleId}
            aria-readonly
            width={LABEL_WIDTH + weeks.length * STEP}
            height={HEADER_HEIGHT + 7 * STEP}
            className="block"
            onKeyDown={moveFocus}
            onMouseLeave={() => setShown(null)}
          >
            <g aria-hidden className="fill-muted-foreground text-[10px]">
              {months.map(({ index, label }) => <text key={index} x={LABEL_WIDTH + index * STEP} y={10}>{label}</text>)}
              {[0, 2, 4, 6].map((day) => (
                <text key={day} x={0} y={HEADER_HEIGHT + day * STEP + 10}>{weekdayName(day, "short")}</text>
              ))}
            </g>
            {weekdays.map((_, day) => (
              <g role="row" key={day}>
                {weeks.map((week, index) => {
                  const cell = week[day];
                  if (!cell) return null;
                  const x = LABEL_WIDTH + index * STEP;
                  const y = HEADER_HEIGHT + day * STEP;
                  const current = position[0] === index && position[1] === day;
                  return (
                    <g
                      key={cell.date}
                      role="gridcell"
                      data-cell={`${index}-${day}`}
                      tabIndex={current ? 0 : -1}
                      aria-label={`${describe(cell)} · ${detail(cell)}`}
                      className="activity-cell"
                      onMouseEnter={() => show(index, day)}
                      onFocus={() => { setPosition([index, day]); show(index, day); }}
                      onBlur={() => setShown(null)}
                    >
                      {/* The gap around the cell belongs to it, too. */}
                      <rect x={x - 1} y={y - 1} width={STEP} height={STEP} fill="transparent" />
                      <rect x={x} y={y} width={CELL} height={CELL} rx={2} className={`activity-${cell.level}`} />
                    </g>
                  );
                })}
              </g>
            ))}
          </svg>
        </div>
        {shown && shownDay && (
          <div
            aria-hidden
            className="pointer-events-none absolute z-10 rounded-md border border-border bg-card px-2.5 py-1.5 text-xs shadow-md"
            style={{
              left: shown.left,
              width: TIP_WIDTH,
              // Above the lower rows, below the upper ones, so it never covers the day.
              ...(shown.day > 3
                ? { bottom: `calc(100% - ${HEADER_HEIGHT + shown.day * STEP - 4}px)` }
                : { top: HEADER_HEIGHT + (shown.day + 1) * STEP + 4 }),
            }}
          >
            <div className="font-medium text-foreground">{detail(shownDay)}</div>
            <div className="text-muted-foreground">{describe(shownDay)}</div>
          </div>
        )}
      </div>

      <div className="mt-2 flex flex-wrap items-center justify-between gap-2 text-[11px] text-muted-foreground">
        <span>{t("空白表示没有找到用量记录，不代表当天没有使用。")}</span>
        <span className="flex items-center gap-1">
          {t("少")}
          <svg aria-hidden width={5 * STEP - 2} height={CELL}>
            {[0, 1, 2, 3, 4].map((level) => (
              <rect key={level} x={level * STEP} width={CELL} height={CELL} rx={2} className={`activity-${level}`} />
            ))}
          </svg>
          {t("多（按四分位数分级）")}
        </span>
      </div>
    </section>
  );
}
