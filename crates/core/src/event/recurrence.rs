use super::{time::Start, Error, RecurrenceId, Result};
use jiff::{tz::AmbiguousOffset, Timestamp};
use std::collections::{BTreeMap, BTreeSet};

const MAX_DAYS: u32 = 36_600;

fn positive(value: &str) -> Result<u32> {
    value
        .parse()
        .ok()
        .filter(|n| *n > 0)
        .ok_or(Error::Malformed)
}

/// Expand only to the end of the requested day or the latest original
/// exception slot, whichever is later. Never truncate a result at the cap.
pub(super) fn expand(
    rule: &str,
    start: &Start,
    through: Timestamp,
    slots: &mut BTreeSet<RecurrenceId>,
) -> Result<()> {
    let rule = rule.to_ascii_uppercase();
    let mut parts = BTreeMap::new();
    for field in rule.split(';') {
        let (key, value) = field.split_once('=').ok_or(Error::Malformed)?;
        if parts.insert(key, value).is_some() || value.is_empty() {
            return Err(Error::Malformed);
        }
    }
    let weekly = match parts.remove("FREQ").ok_or(Error::Malformed)? {
        "DAILY" => false,
        "WEEKLY" => true,
        _ => return Err(Error::Unsupported),
    };
    let interval = positive(parts.remove("INTERVAL").unwrap_or("1"))?;
    let count = parts.remove("COUNT").map(positive).transpose()?;
    let first = start.wall.date().weekday().to_monday_zero_offset() as u32;
    let mut weekdays = [false; 7];
    if let Some(list) = parts.remove("BYDAY") {
        for day in list.split(',') {
            let index = ["MO", "TU", "WE", "TH", "FR", "SA", "SU"]
                .iter()
                .position(|v| *v == day)
                .ok_or(Error::Unsupported)?;
            weekdays[index] = true;
        }
        if !weekdays[first as usize] {
            return Err(Error::Malformed);
        }
    } else if weekly {
        weekdays[first as usize] = true;
    } else {
        weekdays.fill(true);
    }
    if !parts.is_empty() {
        return Err(Error::Unsupported);
    }

    let mut generated = 1; // DTSTART already belongs to the set, even if excluded later.
    let mut wall = start.wall;
    let limit = start.zone.to_datetime(through).date();
    let mut days = 0;
    while count != Some(generated) && wall.date() < limit {
        days += 1;
        if days > MAX_DAYS {
            return Err(Error::ExpansionLimit);
        }
        wall = wall.tomorrow()?;
        let period = if weekly { (first + days) / 7 } else { days };
        if !period.is_multiple_of(interval) || !weekdays[((first + days) % 7) as usize] {
            continue;
        }
        // A nonexistent local recurrence neither occurs nor consumes COUNT.
        if !start.all_day()
            && matches!(
                start.zone.to_ambiguous_timestamp(wall).offset(),
                AmbiguousOffset::Gap { .. }
            )
        {
            continue;
        }
        slots.insert(start.slot(wall)?);
        generated += 1;
    }
    Ok(())
}
