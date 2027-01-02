//! The cron notation: minute, hour, day of the month, month and day of the week. Only the notation: the
//! clock is in Athen (`Athen::beat`), and nothing is asked of the system.
use crate::Result;

const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

/// The values that each field accepts, one bit each.
pub struct Cron {
    fields: [u64; 5],
    /// When both the day of the month and the day of the week are given, one of them is enough.
    either_day: bool,
}

impl Cron {
    pub fn parse(text: &str) -> Result<Self> {
        let parts: Vec<_> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = parts[..] else {
            return Err("a cron expression has 5 fields: minute, hour, day of the month, month, day of the week".into());
        };
        let mut fields = [
            field(minute, 0, 59, &[])?,
            field(hour, 0, 23, &[])?,
            field(day, 1, 31, &[])?,
            field(month, 1, 12, &MONTHS)?,
            field(weekday, 0, 7, &DAYS)?,
        ];
        fields[4] |= fields[4] >> 7 & 1; // Sunday is 0 and 7
        Ok(Self { fields, either_day: !day.starts_with('*') && !weekday.starts_with('*') })
    }

    /// If it is the time: minute, hour, day of the month, month, day of the week from 0 for Sunday.
    pub fn is_now(&self, time: [u32; 5]) -> bool {
        let [minute, hour, day, month, weekday] = std::array::from_fn(|i| self.fields[i] >> time[i] & 1 == 1);
        minute && hour && month && if self.either_day { day || weekday } else { day && weekday }
    }
}

/// `*`, `5`, `1-5`, `mon`, `*/10`, `8-18/2`, or several of them with commas.
fn field(text: &str, min: u32, max: u32, names: &[&str]) -> Result<u64> {
    let wrong = || format!("\"{text}\" is not valid in a cron expression (from {min} to {max})");
    let value = |s: &str| {
        let named = names.iter().position(|n| n.eq_ignore_ascii_case(s)).map(|i| i as u32 + min);
        named.or_else(|| s.parse().ok()).filter(|n| (min..=max).contains(n)).ok_or_else(wrong)
    };
    let mut bits = 0;
    for part in text.split(',') {
        let (range, step) = part.split_once('/').map_or((part, None), |(range, step)| (range, Some(step)));
        let step = step.map_or(Some(1), |s| s.parse().ok()).filter(|n| *n > 0).ok_or_else(wrong)?;
        let (from, to) = match range.split_once('-') {
            _ if range == "*" => (min, max),
            Some((from, to)) => (value(from)?, value(to)?),
            None => (value(range)?, if part.contains('/') { max } else { value(range)? }),
        };
        if from > to {
            return Err(wrong().into());
        }
        (from..=to).step_by(step).for_each(|n| bits |= 1 << n);
    }
    Ok(bits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn knows_when_it_is_time() {
        // Tuesday 5 January, 7:30.
        let now = [30, 7, 5, 1, 2];
        for yes in [
            "* * * * *",
            "30 7 * * *",
            "*/10 * * * *",
            "0,30 6-8 * jan mon-fri",
            "30 7 5 1 2",
            "10/20 7 * * *",
            "30 7 1 * tue", // one of the two days is enough
            "30 7 5 * mon",
            "30 7 */2 * *",
        ] {
            assert!(Cron::parse(yes).unwrap().is_now(now), "{yes}");
        }
        for no in
            ["31 7 * * *", "30 19 * * *", "30 7 6 * *", "30 7 * feb *", "30 7 * * 0", "30 7 1 * mon", "*/7 * * * *"]
        {
            assert!(!Cron::parse(no).unwrap().is_now(now), "{no}");
        }
        let sunday = [0, 0, 3, 1, 0];
        assert!(["0 0 * * 0", "0 0 * * 7", "0 0 * * 5-7"].iter().all(|c| Cron::parse(c).unwrap().is_now(sunday)));
    }

    #[test]
    fn refuses_what_is_not_cron() {
        for bad in [
            "",
            "* * * *",
            "* * * * * *",
            "60 * * * *",
            "* 24 * * *",
            "* * 0 * *",
            "* * * 13 *",
            "* * * * 8",
            "a * * * *",
            "5-1 * * * *",
            "*/0 * * * *",
            "1,,2 * * * *",
            "-1 * * * *",
            "1- * * * *",
            "every day at 7",
            "@daily",
        ] {
            assert!(Cron::parse(bad).is_err(), "{bad}");
        }
    }
}
