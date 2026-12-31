use super::{one, Error, RecurrenceId, Result};
use crate::ical::{Component, Property};
use jiff::{
    civil::{Date, DateTime},
    tz::{AmbiguousOffset, TimeZone, TimeZoneDatabase},
    SignedDuration, Span, Timestamp,
};

impl From<jiff::Error> for Error {
    fn from(_: jiff::Error) -> Self {
        Error::Malformed
    }
}

pub(super) fn zone(name: &str) -> Result<TimeZone> {
    let tz = TimeZoneDatabase::bundled()
        .get(name)
        .map_err(|_| Error::UnsupportedZone)?;
    if tz.is_unknown() {
        return Err(Error::UnsupportedZone);
    }
    Ok(tz)
}

#[derive(Clone, Copy, PartialEq)]
enum Form {
    Date,
    Floating,
    Absolute,
}

pub(super) struct Start {
    pub wall: DateTime,
    pub zone: TimeZone,
    form: Form,
}

impl Start {
    pub fn parse(prop: &Property, value: &str, local: &TimeZone) -> Result<Self> {
        let parameter = |key| match prop.params.get(key).map(Vec::as_slice) {
            None => Ok(None),
            Some([v]) => Ok(Some(v.as_str())),
            _ => Err(Error::Malformed),
        };
        let tzid = parameter("TZID")?;
        let kind = parameter("VALUE")?.unwrap_or("DATE-TIME");
        if kind.eq_ignore_ascii_case("PERIOD") {
            return Err(Error::Unsupported);
        }
        if kind.eq_ignore_ascii_case("DATE") {
            if tzid.is_some() || value.len() != 8 || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(Error::Malformed);
            }
            return Ok(Self {
                wall: Date::strptime("%Y%m%d", value)?.at(0, 0, 0, 0),
                zone: local.clone(),
                form: Form::Date,
            });
        }
        let utc = value.ends_with(['Z', 'z']);
        let basic = value.trim_end_matches(['Z', 'z']);
        if !kind.eq_ignore_ascii_case("DATE-TIME")
            || value.len() != 15 + usize::from(utc)
            || basic.len() != 15
            || !basic.bytes().enumerate().all(|(i, b)| {
                if i == 8 {
                    b == b'T'
                } else {
                    b.is_ascii_digit()
                }
            })
            || basic.ends_with("60")
        {
            return Err(Error::Malformed);
        }
        let wall = DateTime::strptime("%Y%m%dT%H%M%S", basic)?;
        let (zone, form) = match (tzid, utc) {
            (Some(_), true) => return Err(Error::Malformed),
            (Some(name), false) => (zone(name)?, Form::Absolute),
            (None, true) => (TimeZone::UTC, Form::Absolute),
            (None, false) => (local.clone(), Form::Floating),
        };
        Ok(Self { wall, zone, form })
    }

    pub fn all_day(&self) -> bool {
        self.form == Form::Date
    }

    pub fn slot(&self, wall: DateTime) -> Result<Option<RecurrenceId>> {
        if self.all_day() {
            return Ok(Some(RecurrenceId::Date(wall.date())));
        }
        let time = self.zone.to_ambiguous_timestamp(wall);
        if matches!(time.offset(), AmbiguousOffset::Gap { .. }) {
            return Ok(None);
        }
        Ok(Some(if self.form == Form::Floating {
            RecurrenceId::Floating(wall)
        } else {
            RecurrenceId::Instant(time.compatible()?)
        }))
    }

    fn explicit_slot(&self) -> Result<RecurrenceId> {
        // Sliding a gap forward could cancel or replace a different, real slot.
        self.slot(self.wall)?.ok_or(Error::Unsupported)
    }

    pub fn related_slot(
        &self,
        prop: &Property,
        value: &str,
        local: &TimeZone,
    ) -> Result<RecurrenceId> {
        let other = Self::parse(prop, value, local)?;
        if self.form != other.form {
            return Err(Error::Malformed);
        }
        other.explicit_slot()
    }
}

impl RecurrenceId {
    pub(super) fn instant(self, zone: &TimeZone) -> Result<Timestamp> {
        Ok(match self {
            Self::Date(date) => zone.to_timestamp(date.at(0, 0, 0, 0))?,
            Self::Floating(wall) => zone.to_timestamp(wall)?,
            Self::Instant(instant) => instant,
        })
    }
}

// DTEND fixes elapsed time for timed recurrences. DURATION preserves nominal
// calendar days and weeks, which may span more or less than 24 hours per day.
#[derive(Clone, Copy)]
enum Length {
    Exact(SignedDuration),
    Nominal(Span),
}

// Jiff also accepts ISO durations outside the VEVENT grammar, including
// mixed weeks and zero-valued years. Check the units before parsing quantities.
fn duration(value: &str, all_day: bool) -> Result<Span> {
    let value = value
        .strip_prefix('+')
        .unwrap_or(value)
        .to_ascii_uppercase();
    let body = value.strip_prefix('P').ok_or(Error::Malformed)?;
    let units: String = body.chars().filter(|c| !c.is_ascii_digit()).collect();
    if !matches!(units.as_str(), "W" | "D") {
        let time = units.strip_prefix('D').unwrap_or(&units);
        if all_day || !matches!(time, "TH" | "THM" | "THMS" | "TM" | "TMS" | "TS") {
            return Err(Error::Malformed);
        }
    }
    let span: Span = value.parse()?;
    if !span.is_positive() {
        return Err(Error::Malformed);
    }
    Ok(span)
}

pub(super) struct Timing {
    pub start: Start,
    pub start_slot: RecurrenceId,
    length: Length,
}

impl Timing {
    pub fn parse(event: &Component, local: &TimeZone) -> Result<Self> {
        let prop = one(event, "DTSTART")?.ok_or(Error::Malformed)?;
        let start = Start::parse(prop, &prop.value, local)?;
        // Resolving a gap directly would shift DTSTART forward, possibly onto DTEND.
        let start_slot = start.explicit_slot()?;
        let length = match (one(event, "DTEND")?, one(event, "DURATION")?) {
            (Some(_), Some(_)) => return Err(Error::Malformed),
            (Some(prop), None) => {
                let end = Start::parse(prop, &prop.value, local)?;
                if start.form != end.form {
                    return Err(Error::Malformed);
                }
                if start.all_day() {
                    let days = start.wall.date().until(end.wall.date())?;
                    if !days.is_positive() {
                        return Err(Error::Malformed);
                    }
                    Length::Nominal(days)
                } else {
                    let elapsed = start_slot
                        .instant(&start.zone)?
                        .duration_until(end.zone.to_timestamp(end.wall)?);
                    if !elapsed.is_positive() {
                        return Err(Error::Malformed);
                    }
                    Length::Exact(elapsed)
                }
            }
            (None, Some(prop)) => Length::Nominal(duration(&prop.value, start.all_day())?),
            (None, None) if start.all_day() => Length::Nominal(Span::new().days(1)),
            (None, None) => Length::Exact(SignedDuration::ZERO),
        };
        Ok(Self {
            start,
            start_slot,
            length,
        })
    }

    pub fn interval(&self, slot: RecurrenceId) -> Result<(Timestamp, Timestamp)> {
        let start = slot.instant(&self.start.zone)?;
        let end = match (self.length, slot) {
            (Length::Exact(elapsed), _) => start.checked_add(elapsed)?,
            // Midnight itself may be skipped. Resolve each boundary independently.
            (Length::Nominal(span), RecurrenceId::Date(date)) => self
                .start
                .zone
                .to_timestamp(date.checked_add(span)?.at(0, 0, 0, 0))?,
            (Length::Nominal(span), _) => start
                .to_zoned(self.start.zone.clone())
                .checked_add(span)?
                .timestamp(),
        };
        Ok((start, end))
    }
}
