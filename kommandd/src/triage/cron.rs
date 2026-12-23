//! When a cron schedule runs next, as Kubernetes' own library (robfig/cron) reads it.

use k8s_openapi::jiff::{
    civil,
    tz::{Offset, TimeZone},
    Timestamp,
};

const MONTHS: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
/// A schedule that never comes (30 February) stops being looked for: a leap day is at most 8 years away.
const HORIZON_DAYS: usize = 366 * 8;

/// The values a field takes, as bits; and whether it is a plain `*`.
fn field(s: &str, min: u32, max: u32, names: &[&str]) -> Option<(u64, bool)> {
    let value = |v: &str| -> Option<u32> {
        let named = names.iter().position(|n| v.eq_ignore_ascii_case(n));
        let n = match named {
            Some(i) => i as u32 + min,
            None => v.parse().ok()?,
        };
        (min..=max).contains(&n).then_some(n)
    };
    let (mut bits, mut star) = (0u64, false);
    for part in s.split(',') {
        let (range, step) = match part.split_once('/') {
            Some((r, n)) => (r, Some(n.parse::<u32>().ok().filter(|n| *n > 0)?)),
            None => (part, None),
        };
        let (from, to) = match range {
            "*" | "?" => {
                star |= step.is_none_or(|n| n == 1);
                (min, max)
            }
            _ => match range.split_once('-') {
                Some((a, b)) => (value(a)?, value(b)?),
                None => (value(range)?, step.map_or(value(range)?, |_| max)),
            },
        };
        if from > to {
            return None;
        }
        for v in (from..=to).step_by(step.unwrap_or(1) as usize) {
            bits |= 1 << v;
        }
    }
    Some((bits, star))
}

struct Cron {
    minutes: u64,
    hours: u64,
    doms: u64,
    months: u64,
    dows: u64,
    /// A day must satisfy both fields, one being a plain `*`; else either is enough.
    both: bool,
    /// As the schedule or the object says it.
    zone: Option<TimeZone>,
}

fn read(schedule: &str, zone: Option<&str>) -> Option<Cron> {
    let mut text = schedule.trim();
    let mut zone = zone.map(str::to_string);
    if let Some(rest) = text
        .strip_prefix("CRON_TZ=")
        .or_else(|| text.strip_prefix("TZ="))
    {
        let (z, rest) = rest.split_once(' ')?;
        zone = Some(z.into());
        text = rest.trim();
    }
    let text = match text {
        "@yearly" | "@annually" => "0 0 1 1 *",
        "@monthly" => "0 0 1 * *",
        "@weekly" => "0 0 * * 0",
        "@daily" | "@midnight" => "0 0 * * *",
        "@hourly" => "0 * * * *",
        t => t,
    };
    let f: Vec<&str> = text.split_whitespace().collect();
    // six fields (CloudNativePG): seconds first, which change nothing here
    let f = match f.len() {
        5 => &f[..],
        6 => &f[1..],
        _ => return None,
    };
    let (minutes, _) = field(f[0], 0, 59, &[])?;
    let (hours, _) = field(f[1], 0, 23, &[])?;
    let (doms, any_dom) = field(f[2], 1, 31, &[])?;
    let (months, _) = field(f[3], 1, 12, &MONTHS)?;
    // 7 is Sunday too for many tools; Kubernetes refuses it, so it costs nothing to read it
    let (dows, any_dow) = field(f[4], 0, 7, &DAYS)?;
    let dows = dows | (dows >> 7 & 1);

    let zone = match zone.as_deref() {
        Some(z) => Some(TimeZone::get(z).ok()?),
        None => None,
    };
    Some(Cron {
        minutes,
        hours,
        doms,
        months,
        dows,
        both: any_dom || any_dow,
        zone,
    })
}

fn after(c: &Cron, tz: &TimeZone, after: i64) -> Option<i64> {
    let start = Timestamp::from_second(after).ok()?.to_zoned(tz.clone());
    let mut day = start.date();
    for _ in 0..HORIZON_DAYS {
        let dom = c.doms >> day.day() & 1 == 1;
        let dow = c.dows >> day.weekday().to_sunday_zero_offset() & 1 == 1;
        // both given: either is enough
        let on = if c.both { dom && dow } else { dom || dow };
        if on && c.months >> day.month() & 1 == 1 {
            // an hour of margin: the clocks may have been put back
            let first = if day == start.date() {
                start.hour() - 1
            } else {
                0
            };
            for h in (first.max(0)..24).filter(|h| c.hours >> h & 1 == 1) {
                for m in (0..60).filter(|m| c.minutes >> m & 1 == 1) {
                    let at = civil::DateTime::from_parts(day, civil::time(h, m, 0, 0));
                    let z = at.to_zoned(tz.clone()).ok()?;
                    if z.datetime() != at {
                        continue; // an hour the clocks skip: no run, as in Kubernetes
                    }
                    let at = z.timestamp().as_second();
                    if at > after {
                        return Some(at);
                    }
                }
            }
        }
        day = day.tomorrow().ok()?;
    }
    None
}

/// The first run after `t` (Unix seconds); `None` when the schedule isn't understood or never
/// comes. `zone`: an IANA name, UTC when absent.
pub fn next(schedule: &str, zone: Option<&str>, t: i64) -> Option<i64> {
    let c = read(schedule, zone)?;
    after(&c, c.zone.as_ref().unwrap_or(&TimeZone::UTC), t)
}

/// When the `n`th run of a CronJob after `t` is due, and the seconds by which that may be wrong. Without a zone,
/// Kubernetes takes that of its controller, which it doesn't say: a `run` it started leaves only those where that
/// one is on schedule.
pub fn due(
    schedule: &str,
    zone: Option<&str>,
    t: i64,
    run: Option<i64>,
    n: usize,
) -> Option<(i64, i64)> {
    let c = read(schedule, zone)?;
    let nth = |tz: &TimeZone| (0..n).try_fold(t, |t, _| after(&c, tz, t));
    if let Some(tz) = &c.zone {
        return Some((nth(tz)?, 0));
    }
    nth(&TimeZone::UTC)?; // never comes, whatever the zone
    let at = |quarters: i32| TimeZone::fixed(Offset::from_seconds(quarters * 900).unwrap());
    let all = -48..=56; // UTC-12 to UTC+14
    let on = |q: &i32| run.is_some_and(|r| after(&c, &at(*q), r - 1) == Some(r));
    let fits: Vec<i32> = all.clone().filter(on).collect();
    if fits.is_empty() {
        return all.filter_map(|q| nth(&at(q))).max().map(|d| (d, 0));
    }
    // the clocks may have been put back since that run: an hour more, unless it runs every hour or more often
    let one = |q: &i32| {
        let first = after(&c, &at(*q), t)?;
        Some((nth(&at(*q))?, if first - t > 3600 { 3600 } else { 0 }))
    };
    fits.iter().filter_map(one).max()
}

#[cfg(test)]
mod tests {
    use super::{due, next};

    fn at(s: &str) -> i64 {
        s.parse::<k8s_openapi::jiff::Timestamp>()
            .unwrap()
            .as_second()
    }

    #[test]
    fn next_run() {
        let from = "2025-12-06T05:46:40Z"; // a Saturday
        for (schedule, zone, want) in [
            ("0 2 * * *", None, "2025-12-07T02:00:00Z"),
            ("*/15 * * * *", None, "2025-12-06T06:00:00Z"),
            ("30 3 * * 1-5", None, "2025-12-08T03:30:00Z"),
            ("0 0 * * SUN", None, "2025-12-07T00:00:00Z"),
            ("0 0 * * 7", None, "2025-12-07T00:00:00Z"),
            ("0 0 1 jan *", None, "2026-01-01T00:00:00Z"),
            ("0 0 13 * 5", None, "2025-12-12T00:00:00Z"), // the 13th or a Friday
            ("0 0 */2 * 1", None, "2025-12-07T00:00:00Z"), // a step is not a star
            ("0 0 29 2 *", None, "2028-02-29T00:00:00Z"),
            ("5/20 6 * * *", None, "2025-12-06T06:05:00Z"),
            ("@daily", None, "2025-12-07T00:00:00Z"),
            ("0 0 2 * * *", None, "2025-12-07T02:00:00Z"),
            ("0 2 * * *", Some("Asia/Bangkok"), "2025-12-06T19:00:00Z"),
            (
                "CRON_TZ=Asia/Bangkok 0 2 * * *",
                None,
                "2025-12-06T19:00:00Z",
            ),
        ] {
            assert_eq!(
                next(schedule, zone, at(from)),
                Some(at(want)),
                "{schedule} {zone:?}"
            );
        }
        for bad in [
            "",
            "0 0 30 2 *",
            "@every 1h",
            "61 * * * *",
            "a b c d e",
            "0 5-2 * * *",
            "*/0 * * * *",
        ] {
            assert_eq!(next(bad, None, at(from)), None, "{bad}");
        }
        assert_eq!(next("0 0 * * *", Some("Mars/Base"), at(from)), None);
    }

    #[test]
    fn without_a_zone_a_run_is_late_only_if_it_is_late_everywhere_it_could_be() {
        let ran = at("2025-12-06T19:00:00Z"); // 02:00 in Bangkok, the host's own zone
        assert_eq!(
            due("0 2 * * *", None, ran, Some(ran), 1),
            Some((at("2025-12-07T19:00:00Z"), 3600)),
            "said at its hour, and an hour of doubt before calling it late"
        );
        // the zone changes nothing here: said as soon as before
        let ran = at("2025-12-06T19:15:00Z");
        assert_eq!(
            due("*/15 * * * *", None, ran, Some(ran), 1),
            Some((at("2025-12-06T19:30:00Z"), 0))
        );
        assert_eq!(
            due("*/15 * * * *", None, ran, Some(ran), 2),
            Some((at("2025-12-06T19:45:00Z"), 0))
        );
        let zone = Some("Asia/Bangkok");
        assert_eq!(
            due("0 2 * * *", zone, ran, Some(ran), 1),
            Some((at("2025-12-07T19:00:00Z"), 0))
        );
        // Paris, the night the clocks go back: 04:00 is 02:00Z, then 03:00Z: within the doubt
        let ran = at("2026-10-24T02:00:00Z");
        assert_eq!(
            due("0 4 * * *", None, ran, Some(ran), 1),
            Some((at("2026-10-25T02:00:00Z"), 3600))
        );
        assert_eq!(due("0 0 30 2 *", None, ran, None, 1), None);
        let never = due("0 2 * * *", None, at("2025-12-06T12:00:00Z"), None, 1).unwrap();
        assert!(never.0 >= at("2025-12-07T11:00:00Z"));
    }

    #[test]
    fn an_hour_the_clocks_skip_has_no_run() {
        let from = at("2026-03-28T12:00:00Z"); // Paris goes from 2:00 to 3:00 on the 29th
        assert_eq!(
            next("30 2 * * *", Some("Europe/Paris"), from),
            Some(at("2026-03-30T00:30:00Z"))
        );
    }
}
