import { createIntl } from "react-intl";
import { describe, expect, it } from "vitest";
import { describeCron } from "./schedule";

const intl = createIntl({ locale: "en", onError: () => undefined });

describe("describeCron", () => {
  it.each([
    ["0 2 * * *", "Every day at 02:00"],
    ["30 9 * * 1-5", "Monday to Friday at 09:30"],
    ["0 17 * * 1", "Every Monday at 17:00"],
    ["0 8 * * 7", "Every Sunday at 08:00"],
    ["0 6 1 * *", "Day 1 of every month at 06:00"],
    ["*/15 * * * *", "Every 15 minutes"],
    ["* * * * *", "Every minute"],
    ["0 * * * *", "Every hour"],
    ["0 */4 * * *", "Every 4 hours"],
  ])("says %s as %s", (cron, words) => {
    expect(describeCron(cron, intl)).toBe(words);
  });

  it.each(["5 * * * *", "0 9 1 1 *", "0 9 1 * 1", "0 9,17 * * *", "61 9 * * *", "nonsense", ""])(
    "does not guess at %j",
    (cron) => {
      expect(describeCron(cron, intl)).toBeNull();
    },
  );
});
