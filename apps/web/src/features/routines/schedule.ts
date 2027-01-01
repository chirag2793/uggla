import type { IntlShape } from "react-intl";

const PLAIN_NUMBER = /^\d{1,2}$/;

/**
 * A cron line in words, for the shapes people use: every few minutes or hours, and a time every
 * day, on weekdays, on one weekday or on one day of the month. Null for anything else, so the
 * caller shows the line itself rather than a wrong guess.
 */
export function describeCron(cron: string, intl: IntlShape): string | null {
  const parts = cron.trim().split(/\s+/);
  const [minute, hour, day, month, weekday] = parts;
  if (
    parts.length !== 5 ||
    minute === undefined ||
    hour === undefined ||
    day === undefined ||
    weekday === undefined ||
    month !== "*"
  ) {
    return null;
  }
  const everyDay = day === "*" && weekday === "*";
  const minuteStep = /^\*\/(\d{1,2})$/.exec(minute)?.[1];
  if (everyDay && hour === "*" && (minute === "*" || minuteStep !== undefined)) {
    return intl.formatMessage(
      {
        id: "routines.everyMinutes",
        defaultMessage: "{count, plural, one {Every minute} other {Every # minutes}}",
      },
      { count: Number(minuteStep ?? 1) },
    );
  }
  const hourStep = /^\*\/(\d{1,2})$/.exec(hour)?.[1];
  if (everyDay && minute === "0" && (hour === "*" || hourStep !== undefined)) {
    return intl.formatMessage(
      {
        id: "routines.everyHours",
        defaultMessage: "{count, plural, one {Every hour} other {Every # hours}}",
      },
      { count: Number(hourStep ?? 1) },
    );
  }
  if (!PLAIN_NUMBER.test(minute) || !PLAIN_NUMBER.test(hour)) {
    return null;
  }
  if (Number(minute) > 59 || Number(hour) > 23) {
    return null;
  }
  const time = `${hour.padStart(2, "0")}:${minute.padStart(2, "0")}`;
  if (everyDay) {
    return intl.formatMessage(
      { id: "routines.everyDayAt", defaultMessage: "Every day at {time}" },
      { time },
    );
  }
  if (day === "*" && /^(1-5|mon-fri)$/i.test(weekday)) {
    return intl.formatMessage(
      { id: "routines.weekdaysAt", defaultMessage: "Monday to Friday at {time}" },
      { time },
    );
  }
  if (day === "*" && /^[0-7]$/.test(weekday)) {
    // 2023-01-01 was a Sunday, which cron calls 0 and 7.
    const name = intl.formatDate(Date.UTC(2023, 0, 1 + (Number(weekday) % 7)), {
      weekday: "long",
      timeZone: "UTC",
    });
    return intl.formatMessage(
      { id: "routines.weekdayAt", defaultMessage: "Every {weekday} at {time}" },
      { weekday: name, time },
    );
  }
  if (weekday === "*" && PLAIN_NUMBER.test(day) && Number(day) >= 1 && Number(day) <= 31) {
    return intl.formatMessage(
      { id: "routines.monthDayAt", defaultMessage: "Day {day} of every month at {time}" },
      { day: Number(day), time },
    );
  }
  return null;
}
