//! Turns a sentence such as "every Monday at 8am" into a cron expression, so a person can set up
//! a routine without knowing cron. The phrases are deliberately few and exact: anything that is
//! not understood is refused with a hint rather than guessed, because a routine that runs at the
//! wrong time is worse than one that is not created.

use chrono::{DateTime, Duration, Utc};

use crate::CronSchedule;
use crate::error::SchedulerError;

/// Shortest interval a routine may be given in words.
const MIN_MINUTES: u32 = 5;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSchedule {
    /// Five-field cron expression.
    pub cron: String,
    /// The schedule in plain words, as it was understood, for the person to confirm.
    pub description: String,
}

fn err(message: impl Into<String>) -> SchedulerError {
    SchedulerError::InvalidCron(message.into())
}

const HINT: &str = "try \"every day at 8am\", \"every weekday at 17:30\", \"every Monday and Friday at 9am\", \"on the 1st of every month at 9am\", \"every 2 hours\" or \"every 15 minutes\"";

const DAYS: [(&str, u32); 7] = [
    ("sunday", 0),
    ("monday", 1),
    ("tuesday", 2),
    ("wednesday", 3),
    ("thursday", 4),
    ("friday", 5),
    ("saturday", 6),
];

fn day_number(word: &str) -> Option<u32> {
    let word = word.strip_suffix('s').unwrap_or(word);
    DAYS.iter()
        .find(|(name, _)| *name == word || (word.len() >= 3 && name.starts_with(word)))
        .map(|(_, n)| *n)
}

fn day_name(n: u32) -> &'static str {
    DAYS.iter()
        .find(|(_, d)| *d == n)
        .map_or("", |(name, _)| name)
}

/// Parses `8am`, `8:30 pm`, `17:45`, `noon` or `midnight` into (hour, minute).
fn parse_time(words: &[&str]) -> Result<(u32, u32), SchedulerError> {
    let joined = words.join("");
    let bad = || {
        err(format!(
            "could not read the time \"{}\"; {HINT}",
            words.join(" ")
        ))
    };
    match joined.as_str() {
        "noon" | "midday" => return Ok((12, 0)),
        "midnight" => return Ok((0, 0)),
        _ => {}
    }
    let (digits, meridiem) = if let Some(d) = joined.strip_suffix("am") {
        (d, Some(false))
    } else if let Some(d) = joined.strip_suffix("pm") {
        (d, Some(true))
    } else {
        (joined.as_str(), None)
    };
    let (h, m) = match digits.split_once(':') {
        Some((h, m)) => (
            h.parse::<u32>().map_err(|_| bad())?,
            m.parse::<u32>().map_err(|_| bad())?,
        ),
        None => (digits.parse::<u32>().map_err(|_| bad())?, 0),
    };
    let hour = match meridiem {
        Some(pm) => {
            if !(1..=12).contains(&h) {
                return Err(bad());
            }
            (h % 12) + if pm { 12 } else { 0 }
        }
        None => h,
    };
    if hour > 23 || m > 59 {
        return Err(bad());
    }
    Ok((hour, m))
}

fn ordinal(n: u32) -> String {
    let suffix = match (n % 10, n % 100) {
        (_, 11..=13) => "th",
        (1, _) => "st",
        (2, _) => "nd",
        (3, _) => "rd",
        _ => "th",
    };
    format!("{n}{suffix}")
}

fn clock(h: u32, m: u32) -> String {
    format!("{h:02}:{m:02}")
}

/// A five-field cron line, such as `0 9 * * 1`, or `None` when `input` is not one.
fn cron_line(input: &str) -> Option<Result<ParsedSchedule, SchedulerError>> {
    let fields: Vec<&str> = input.split_whitespace().collect();
    let numeric = |f: &&str| f.starts_with(|c: char| c.is_ascii_digit() || c == '*');
    // The first two are minutes and hours, which no phrase here starts with.
    if fields.len() != 5 || !fields[..2].iter().all(numeric) {
        return None;
    }
    let cron = fields.join(" ");
    Some(
        CronSchedule::parse(&cron, "UTC")
            .and_then(|_| check_minutes(fields[0]))
            .map(|()| ParsedSchedule {
                description: format!("on the cron schedule {cron}"),
                cron,
            }),
    )
}

/// Holds the minutes of a cron line to the shortest interval that words may ask for.
fn check_minutes(field: &str) -> Result<(), SchedulerError> {
    let probe = CronSchedule::parse(&format!("{field} * * * *"), "UTC")?;
    let mut at = DateTime::<Utc>::UNIX_EPOCH;
    let end = at + Duration::hours(2);
    let mut last: Option<DateTime<Utc>> = None;
    while let Some(due) = probe.next_due(at)?.filter(|due| *due <= end) {
        if last.is_some_and(|l| due - l < Duration::minutes(i64::from(MIN_MINUTES))) {
            return Err(err(format!(
                "a routine can run at most every {MIN_MINUTES} minutes"
            )));
        }
        last = Some(due);
        at = due;
    }
    Ok(())
}

/// Parses `input` into a schedule.
pub fn parse_schedule(input: &str) -> Result<ParsedSchedule, SchedulerError> {
    if let Some(line) = cron_line(input) {
        return line;
    }
    let lowered = input.to_ascii_lowercase().replace(',', " ");
    let words: Vec<&str> = lowered
        .split_whitespace()
        .filter(|w| {
            !matches!(
                *w,
                "the" | "of" | "a" | "on" | "each" | "and" | "&" | "every"
            )
        })
        .collect();
    // `every` was dropped above so "every day" and "day" read the same; remember it was said.
    let said_every = lowered
        .split_whitespace()
        .any(|w| w == "every" || w == "each");
    if words.is_empty() {
        return Err(err(format!("describe when it should run; {HINT}")));
    }

    // Intervals: "every 15 minutes", "every 2 hours", "hourly".
    if let Some(i) = words.iter().position(|w| w.parse::<u32>().is_ok())
        && said_every
        && let Some(unit) = words.get(i + 1)
        && unit.trim_end_matches('s') != "day"
        && matches!(unit.trim_end_matches('s'), "minute" | "min" | "hour" | "hr")
    {
        let n: u32 = words[i].parse().unwrap_or(0);
        return match unit.trim_end_matches('s') {
            "minute" | "min" => {
                if !(MIN_MINUTES..=59).contains(&n) {
                    return Err(err(format!(
                        "minutes must be between {MIN_MINUTES} and 59; use hours for longer gaps"
                    )));
                }
                Ok(ParsedSchedule {
                    cron: format!("*/{n} * * * *"),
                    description: format!("every {n} minutes"),
                })
            }
            _ => {
                if !(1..=23).contains(&n) {
                    return Err(err(
                        "hours must be between 1 and 23; use \"every day\" for 24",
                    ));
                }
                Ok(ParsedSchedule {
                    cron: if n == 1 {
                        "0 * * * *".into()
                    } else {
                        format!("0 */{n} * * *")
                    },
                    description: if n == 1 {
                        "every hour".into()
                    } else {
                        format!("every {n} hours")
                    },
                })
            }
        };
    }
    if matches!(words.as_slice(), ["hourly"] | ["hour"]) {
        return Ok(ParsedSchedule {
            cron: "0 * * * *".into(),
            description: "every hour".into(),
        });
    }
    if words.iter().any(|w| matches!(*w, "minute" | "minutes"))
        && !words.iter().any(|w| w.parse::<u32>().is_ok())
    {
        return Err(err(format!(
            "an interval needs a number of at least {MIN_MINUTES} minutes; {HINT}"
        )));
    }

    // Everything else is "<days> at <time>": split at `at`, or at a trailing time.
    let at = words.iter().position(|w| *w == "at");
    let split = at.map(|i| (i, i + 1)).or_else(|| {
        words
            .iter()
            .position(|w| {
                w.starts_with(|c: char| c.is_ascii_digit())
                    || matches!(*w, "noon" | "midday" | "midnight")
            })
            .map(|i| (i, i))
    });
    let (day_words, time_words): (&[&str], &[&str]) = match split {
        Some((day_end, time_start)) => (&words[..day_end], &words[time_start..]),
        None => (&words[..], &[][..]),
    };
    if time_words.is_empty() {
        return Err(err(format!(
            "say what time it should run, for example \"at 8am\"; {HINT}"
        )));
    }
    let (hour, minute) = parse_time(time_words)?;
    let time = clock(hour, minute);

    let mut day_of_month = "*".to_string();
    let mut day_of_week = "*".to_string();
    let description;
    let numbers: Vec<u32> = day_words
        .iter()
        .filter_map(|w| {
            let digits = w.trim_end_matches(|c: char| c.is_ascii_alphabetic());
            digits.parse::<u32>().ok()
        })
        .collect();
    let monthly = day_words
        .iter()
        .any(|w| matches!(*w, "month" | "monthly" | "months"));
    let weekdays: Vec<u32> = day_words.iter().filter_map(|w| day_number(w)).collect();

    if day_words
        .iter()
        .any(|w| matches!(*w, "weekday" | "weekdays"))
    {
        day_of_week = "1-5".into();
        description = format!("every weekday at {time}");
    } else if day_words
        .iter()
        .any(|w| matches!(*w, "weekend" | "weekends"))
    {
        day_of_week = "0,6".into();
        description = format!("every Saturday and Sunday at {time}");
    } else if monthly || !numbers.is_empty() {
        if day_words.contains(&"last") {
            day_of_month = "L".into();
            description = format!("on the last day of every month at {time}");
        } else {
            let day = numbers.first().copied().ok_or_else(|| {
                err(format!(
                    "say which day of the month, for example \"on the 1st of every month\"; {HINT}"
                ))
            })?;
            if !(1..=28).contains(&day) {
                return Err(err(
                    "the day of the month must be 1 to 28 so it exists in every month; use \"last day\" for month end",
                ));
            }
            day_of_month = day.to_string();
            description = format!("on the {} of every month at {time}", ordinal(day));
        }
    } else if !weekdays.is_empty() {
        let mut sorted = weekdays.clone();
        sorted.sort_unstable();
        sorted.dedup();
        day_of_week = sorted
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        let names: Vec<String> = sorted
            .iter()
            .map(|d| {
                let n = day_name(*d);
                format!("{}{}", n[..1].to_ascii_uppercase(), &n[1..])
            })
            .collect();
        description = format!("every {} at {time}", names.join(" and "));
    } else if day_words
        .iter()
        .any(|w| matches!(*w, "day" | "days" | "daily" | "everyday"))
        || (day_words.is_empty() && (said_every || at.is_some()))
    {
        description = format!("every day at {time}");
    } else {
        return Err(err(format!(
            "could not understand \"{}\"; {HINT}",
            input.trim()
        )));
    }

    Ok(ParsedSchedule {
        cron: format!("{minute} {hour} {day_of_month} * {day_of_week}"),
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cron(text: &str) -> String {
        parse_schedule(text)
            .unwrap_or_else(|e| panic!("{text}: {e}"))
            .cron
    }

    #[test]
    fn daily_and_time_formats() {
        assert_eq!(cron("every day at 8am"), "0 8 * * *");
        assert_eq!(cron("Daily at 8:30 PM"), "30 20 * * *");
        assert_eq!(cron("every day at 17:45"), "45 17 * * *");
        assert_eq!(cron("every day at noon"), "0 12 * * *");
        assert_eq!(cron("daily at midnight"), "0 0 * * *");
        assert_eq!(cron("at 12am"), "0 0 * * *");
        assert_eq!(cron("at 12pm"), "0 12 * * *");
    }

    #[test]
    fn weekdays_and_named_days() {
        assert_eq!(cron("every weekday at 9"), "0 9 * * 1-5");
        assert_eq!(cron("every Monday at 8am"), "0 8 * * 1");
        assert_eq!(cron("every Friday and Monday at 5pm"), "0 17 * * 1,5");
        assert_eq!(cron("Mondays, Wednesdays at 7:15"), "15 7 * * 1,3");
        assert_eq!(cron("weekly on tue at 10am"), "0 10 * * 2");
        assert_eq!(cron("every weekend at 10am"), "0 10 * * 0,6");
    }

    #[test]
    fn monthly() {
        assert_eq!(cron("on the 1st of every month at 9am"), "0 9 1 * *");
        assert_eq!(cron("monthly on the 15th at 6pm"), "0 18 15 * *");
        assert_eq!(cron("last day of every month at noon"), "0 12 L * *");
        assert!(parse_schedule("on the 31st of every month at 9am").is_err());
    }

    #[test]
    fn a_cron_line_is_taken_as_it_is() {
        for line in [
            "0 9 * * 1",
            "*/15 * * * *",
            "0,30 8-18 * * 1-5",
            "5 4 L * *",
        ] {
            let p = parse_schedule(line).unwrap_or_else(|e| panic!("{line}: {e}"));
            assert_eq!(p.cron, line);
            assert!(p.description.contains(line), "{}", p.description);
        }
        assert_eq!(cron("  0   9 * *  MON "), "0 9 * * MON");
    }

    #[test]
    fn a_cron_line_that_is_wrong_or_too_frequent_is_refused() {
        for line in [
            "99 9 * * 1",
            "0 25 * * *",
            "* * * * *",
            "*/4 9 * * 1",
            "0,2 9 * * 1",
        ] {
            assert!(parse_schedule(line).is_err(), "{line} should be refused");
        }
        assert!(parse_schedule("*/5 * * * *").is_ok());
        // The gap over the full hour counts too.
        assert!(parse_schedule("1,58 * * * *").is_err());
    }

    #[test]
    fn intervals() {
        assert_eq!(cron("every 15 minutes"), "*/15 * * * *");
        assert_eq!(cron("every hour"), "0 * * * *");
        assert_eq!(cron("hourly"), "0 * * * *");
        assert_eq!(cron("every 6 hours"), "0 */6 * * *");
        assert!(parse_schedule("every 1 minute").is_err());
        assert!(parse_schedule("every minute").is_err());
        assert!(parse_schedule("every 24 hours").is_err());
    }

    #[test]
    fn guesses_are_refused() {
        for bad in [
            "",
            "sometimes",
            "every day",
            "every monday",
            "every day at 25:00",
            "at 13pm",
            "whenever you like at 9",
        ] {
            assert!(parse_schedule(bad).is_err(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn what_was_understood_is_repeated_back() {
        let p = parse_schedule("every monday and friday at 5pm").unwrap();
        assert_eq!(p.description, "every Monday and Friday at 17:00");
        assert_eq!(
            parse_schedule("every weekday at 9").unwrap().description,
            "every weekday at 09:00"
        );
        assert_eq!(
            parse_schedule("on the 2nd of every month at 7am")
                .unwrap()
                .description,
            "on the 2nd of every month at 07:00"
        );
    }

    #[test]
    fn every_phrase_gives_a_cron_the_scheduler_accepts() {
        for text in [
            "every day at 8am",
            "every weekday at 9",
            "every Friday and Monday at 5pm",
            "on the 1st of every month at 9am",
            "last day of every month at noon",
            "every 15 minutes",
            "every 6 hours",
            "every weekend at 10am",
        ] {
            let p = parse_schedule(text).unwrap();
            let schedule = crate::CronSchedule::parse(&p.cron, "Europe/Berlin")
                .unwrap_or_else(|e| panic!("{text} -> {}: {e}", p.cron));
            assert!(
                schedule.next_due(chrono::Utc::now()).unwrap().is_some(),
                "{text}"
            );
        }
    }
}
