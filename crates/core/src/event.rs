//! Read-only Daily Plan membership for one canonical VEVENT series.
//! Uses bundled time-zone data and never consults the system clock or zone.

mod recurrence;
mod time;

use self::time::{zone, Timing};
use crate::{
    ical::{Calendar, Component, Property},
    DavKind, ForeignObjectRef, SourceAvailability,
};
use jiff::{
    civil::{Date, DateTime},
    Timestamp,
};
use std::collections::{BTreeMap, BTreeSet};

/// The original slot, independent of the requested day and any rescheduling.
/// Floating and date values stay independent of the viewer's time zone.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum RecurrenceId {
    Date(Date),
    Floating(DateTime),
    Instant(Timestamp),
}

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct EventReferenceKey {
    /// Account, source Space and object, excluding the DAV UID.
    pub source_fingerprint: String,
    /// None for a standalone event, even when its start changes.
    pub recurrence_id: Option<RecurrenceId>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EventOccurrence {
    pub key: EventReferenceKey,
    /// Unclipped effective interval. Equal endpoints denote a point event.
    pub start: Timestamp,
    pub end: Timestamp,
    pub all_day: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Error {
    InvalidSource,
    Unavailable,
    Malformed,
    Unsupported,
    UnsupportedZone,
    ExpansionLimit,
}

type Result<T> = std::result::Result<T, Error>;

const MAX_EXPLICIT_SLOTS: usize = 4096;

fn one<'a>(event: &'a Component, name: &str) -> Result<Option<&'a Property>> {
    let mut props = event.properties_named(name);
    let first = props.next();
    if props.next().is_some() {
        return Err(Error::Malformed);
    }
    Ok(first)
}

fn cancelled(event: &Component) -> Result<bool> {
    Ok(one(event, "STATUS")?.is_some_and(|p| p.value.eq_ignore_ascii_case("CANCELLED")))
}

struct Series<'a> {
    master: &'a Component,
    exceptions: Vec<(&'a Property, &'a Component)>,
}

fn series(calendar: &Calendar) -> Result<Series<'_>> {
    let mut master = None;
    let mut exceptions = Vec::new();
    let mut uid = None;
    for event in calendar.root().components_named("VEVENT") {
        let value = &one(event, "UID")?.ok_or(Error::Malformed)?.value;
        if value.trim().is_empty() || uid.replace(value).is_some_and(|prior| prior != value) {
            return Err(Error::Malformed);
        }
        if let Some(id) = one(event, "RECURRENCE-ID")? {
            if exceptions.len() == MAX_EXPLICIT_SLOTS {
                return Err(Error::ExpansionLimit);
            }
            if id.params.contains_key("RANGE")
                || ["RRULE", "RDATE", "EXDATE", "EXRULE"]
                    .iter()
                    .any(|name| event.properties_named(name).next().is_some())
            {
                return Err(Error::Unsupported);
            }
            exceptions.push((id, event));
        } else if master.replace(event).is_some() {
            return Err(Error::Malformed);
        }
    }
    Ok(Series {
        master: master.ok_or(Error::Malformed)?,
        exceptions,
    })
}

/// Select occurrences intersecting a local civil day, sorted by start and key.
/// Archived, deleted and cancelled sources have no active members. An
/// unavailable source must be handled separately from a successful empty day.
/// Only DAILY/WEEKLY rules with INTERVAL, COUNT and plain BYDAY are supported.
pub fn occurrences_on(
    source: &ForeignObjectRef,
    availability: SourceAvailability,
    calendar: &Calendar,
    day: Date,
    local_zone: &str,
) -> Result<Vec<EventOccurrence>> {
    if source.kind != DavKind::Event {
        return Err(Error::InvalidSource);
    }
    let fingerprint = source
        .identity_fingerprint()
        .map_err(|_| Error::InvalidSource)?;
    match availability {
        SourceAvailability::Archived | SourceAvailability::Deleted => return Ok(Vec::new()),
        SourceAvailability::Unavailable => return Err(Error::Unavailable),
        SourceAvailability::Available => {}
    }
    let local = zone(local_zone)?;
    let from = local.to_timestamp(day.at(0, 0, 0, 0))?;
    let until = local.to_timestamp(day.tomorrow()?.at(0, 0, 0, 0))?;
    let Series { master, exceptions } = series(calendar)?;
    if cancelled(master)? {
        return Ok(Vec::new());
    }
    if calendar
        .root()
        .components_named("VTIMEZONE")
        .next()
        .is_some()
        || master.properties_named("EXRULE").next().is_some()
    {
        return Err(Error::Unsupported);
    }

    let timing = Timing::parse(master, &local)?;
    let start = &timing.start;
    let rule = one(master, "RRULE")?;
    let recurring = rule.is_some() || master.properties_named("RDATE").next().is_some();
    let mut slots = BTreeSet::from([start.explicit_slot()?]);
    let mut excluded = BTreeSet::new();
    let mut explicit = exceptions.len();
    for (name, set) in [("RDATE", &mut slots), ("EXDATE", &mut excluded)] {
        for property in master.properties_named(name) {
            for value in property.value.split(',') {
                explicit += 1;
                if explicit > MAX_EXPLICIT_SLOTS {
                    return Err(Error::ExpansionLimit);
                }
                set.insert(start.related_slot(property, value, &local)?);
            }
        }
    }
    let mut through = until;
    let mut overrides = BTreeMap::new();
    for (id, event) in exceptions {
        let slot = start.related_slot(id, &id.value, &local)?;
        if !recurring || overrides.insert(slot, event).is_some() {
            return Err(Error::Malformed);
        }
        through = through.max(slot.instant(&start.zone)?);
    }
    if let Some(rule) = rule {
        recurrence::expand(&rule.value, start, through, &mut slots)?;
    }
    if overrides.keys().any(|id| !slots.contains(id)) {
        return Err(Error::Malformed);
    }

    let mut occurrences = Vec::new();
    for slot in slots.difference(&excluded).copied() {
        let ((start, end), all_day) = if let Some(event) = overrides.get(&slot) {
            if cancelled(event)? {
                continue;
            }
            let moved = Timing::parse(event, &local)?;
            let actual = moved.start.explicit_slot()?;
            (moved.interval(actual)?, moved.start.all_day())
        } else {
            (timing.interval(slot)?, start.all_day())
        };
        let overlaps = if start == end {
            !all_day && (from..until).contains(&start)
        } else {
            from < until && start < until && end > from
        };
        if overlaps {
            occurrences.push(EventOccurrence {
                key: EventReferenceKey {
                    source_fingerprint: fingerprint.clone(),
                    recurrence_id: recurring.then_some(slot),
                },
                start,
                end,
                all_day,
            });
        }
    }
    occurrences.sort_by(|a, b| (a.start, &a.key).cmp(&(b.start, &b.key)));
    Ok(occurrences)
}
