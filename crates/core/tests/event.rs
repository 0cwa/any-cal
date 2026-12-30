use any_cal_core::{
    event::{occurrences_on, Error, EventOccurrence, RecurrenceId},
    ical::Calendar,
    DavKind, ForeignObjectRef,
    SourceAvailability::{self, *},
};
use jiff::{civil::date, Timestamp};

const STOCKHOLM: &str = "Europe/Stockholm";

fn source() -> ForeignObjectRef {
    ForeignObjectRef::new("ab".repeat(32), "work", "event", DavKind::Event, None).unwrap()
}

fn calendar(fields: &str) -> Calendar {
    Calendar::parse(&format!(
        "BEGIN:VCALENDAR\nBEGIN:VEVENT\nUID:meeting\n{fields}\nEND:VEVENT\nEND:VCALENDAR\n"
    ))
    .unwrap()
}

fn day(event: &Calendar, day: &str, zone: &str) -> Vec<EventOccurrence> {
    occurrences_on(&source(), Available, event, day.parse().unwrap(), zone).unwrap()
}

fn utc(value: &str) -> Timestamp {
    value.parse().unwrap()
}

#[test]
fn same_instant_and_floating_wall_time_can_belong_to_different_days() {
    let absolute = calendar("DTSTART:20260329T223000Z");
    let zoned = calendar("DTSTART;TZID=America/New_York:20260329T183000");
    let floating = calendar("DTSTART:20260329T223000");
    let next = day(&absolute, "2026-03-30", STOCKHOLM);
    assert_eq!(next.len(), 1);
    assert_eq!(next, day(&zoned, "2026-03-30", STOCKHOLM));
    assert!(day(&absolute, "2026-03-29", STOCKHOLM).is_empty());
    assert!(day(&floating, "2026-03-30", STOCKHOLM).is_empty());
    let point = &day(&floating, "2026-03-29", STOCKHOLM)[0];
    assert_eq!(point.start, utc("2026-03-29T20:30:00Z"));
    assert_eq!(point.end, point.start);
    assert_eq!(point.key, next[0].key);
    assert_eq!(point.key.recurrence_id, None);
}

#[test]
fn overlap_is_half_open_and_keeps_the_original_multi_day_interval() {
    let event = calendar("DTSTART:20261024T233000\nDTEND:20261026T000000");
    let first = day(&event, "2026-10-24", STOCKHOLM);
    assert_eq!(first.len(), 1);
    assert_eq!(first, day(&event, "2026-10-25", STOCKHOLM));
    assert_eq!(first[0].end, utc("2026-10-25T23:00:00Z"));
    assert!(day(&event, "2026-10-26", STOCKHOLM).is_empty());
    let late = calendar("DTSTART:20261025T225959Z");
    assert_eq!(day(&late, "2026-10-25", STOCKHOLM).len(), 1);
    let midnight = calendar("DTSTART:20261025T230000Z");
    assert!(day(&midnight, "2026-10-25", STOCKHOLM).is_empty());
    assert_eq!(day(&midnight, "2026-10-26", STOCKHOLM).len(), 1);
}

#[test]
fn date_values_are_local_calendar_days_across_dst() {
    let event = calendar("DTSTART;VALUE=DATE:20260329");
    let first = &day(&event, "2026-03-29", STOCKHOLM)[0];
    assert!(first.all_day);
    assert_eq!(first.start, utc("2026-03-28T23:00:00Z"));
    assert_eq!(first.end, utc("2026-03-29T22:00:00Z"));
    assert!(day(&event, "2026-03-30", STOCKHOLM).is_empty());

    // The local clock jumped from 23:59 to 01:00 at the start of this day.
    let gap = calendar("DTSTART;VALUE=DATE:20181104\nDURATION:P1D");
    let brazil = "America/Sao_Paulo";
    assert_eq!(
        day(&gap, "2018-11-04", brazil)[0].end,
        utc("2018-11-05T02:00:00Z")
    );
    assert!(day(&gap, "2018-11-05", brazil).is_empty());

    let recurring = calendar(
        "DTSTART;VALUE=DATE:20261024\nDTEND;VALUE=DATE:20261026\nRRULE:FREQ=DAILY;COUNT=2",
    );
    let both = day(&recurring, "2026-10-25", STOCKHOLM);
    assert_eq!(both.len(), 2);
    assert_ne!(both[0].key, both[1].key);
    assert_eq!(
        both[1].key.recurrence_id,
        Some(RecurrenceId::Date(date(2026, 10, 25)))
    );
    assert_eq!(day(&recurring, "2026-10-26", STOCKHOLM), both[1..]);
    assert!(day(&recurring, "2026-10-27", STOCKHOLM).is_empty());
}

#[test]
fn rdate_and_exdate_match_absolute_slots_across_time_forms() {
    let event = calendar(concat!(
        "DTSTART;TZID=Europe/Stockholm:20260328T090000\n",
        "RDATE;TZID=Europe/Stockholm:20260329T090000,20260330T090000\n",
        "RDATE:20260330T070000Z\nEXDATE:20260329T070000Z"
    ));
    assert!(day(&event, "2026-03-29", STOCKHOLM).is_empty());
    let result = day(&event, "2026-03-30", STOCKHOLM);
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].start, utc("2026-03-30T07:00:00Z"));
}

#[test]
fn nominal_day_and_elapsed_hours_have_different_dst_endpoints() {
    let event = |duration| {
        calendar(&format!(
            "DTSTART;TZID=Europe/Stockholm:20260329T000000\nDURATION:{duration}"
        ))
    };
    assert!(day(&event("P1D"), "2026-03-30", STOCKHOLM).is_empty());
    assert_eq!(
        day(&event("PT24H"), "2026-03-30", STOCKHOLM)[0].end,
        utc("2026-03-29T23:00:00Z")
    );
}

#[test]
fn weekly_recurrence_stays_on_wall_time_and_skips_nonexistent_slots() {
    let weekly =
        calendar("DTSTART;TZID=Europe/Stockholm:20260322T023000\nRRULE:FREQ=WEEKLY;COUNT=2");
    assert!(day(&weekly, "2026-03-29", STOCKHOLM).is_empty());
    assert_eq!(
        day(&weekly, "2026-04-05", STOCKHOLM)[0].start,
        utc("2026-04-05T00:30:00Z")
    );
    assert!(day(&weekly, "2026-04-12", STOCKHOLM).is_empty());
    let fold = calendar("DTSTART;TZID=Europe/Stockholm:20261018T023000\nRRULE:FREQ=WEEKLY;COUNT=2");
    assert_eq!(
        day(&fold, "2026-10-25", STOCKHOLM)[0].start,
        utc("2026-10-25T00:30:00Z")
    );
}

#[test]
fn repeated_queries_preserve_canonical_data_and_original_slots_across_moves() {
    let original =
        calendar("DTSTART:20260921T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE;INTERVAL=2;COUNT=4");
    let changed = calendar(concat!(
        "DTSTART:20260921T090000Z\nRRULE:FREQ=WEEKLY;BYDAY=MO,WE;INTERVAL=2;COUNT=4\n",
        "RDATE:20260923T090000Z,20260923T090000Z,20260923T150000Z\n",
        "EXDATE:20260921T090000Z,20260923T150000Z\n",
        "X-VENDOR:keep\nBEGIN:VALARM\nACTION:DISPLAY\nEND:VALARM\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID:20261005T090000Z\nDTSTART:20260923T080000Z\nDURATION:PT1H\nEND:VEVENT\n",
        "BEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID:20261007T090000Z\nSTATUS:CANCELLED"
    ));
    let before = changed.clone();
    let result = day(&changed, "2026-09-23", "UTC");
    assert_eq!(result.len(), 2);
    assert_eq!(result[0].start, utc("2026-09-23T08:00:00Z"));
    assert_eq!(result[0].end, utc("2026-09-23T09:00:00Z"));
    assert_eq!(result[0].key, day(&original, "2026-10-05", "UTC")[0].key);
    assert_eq!(result[1].key, day(&original, "2026-09-23", "UTC")[0].key);
    for empty in [
        "2026-09-21",
        "2026-09-28",
        "2026-10-05",
        "2026-10-07",
        "2026-10-19",
    ] {
        assert!(day(&changed, empty, "UTC").is_empty(), "{empty}");
    }
    assert_eq!(day(&changed, "2026-09-23", "UTC"), result);
    assert_eq!(changed, before);
}

#[test]
fn reference_keys_isolate_sources_and_ignore_uid_and_viewer_zone() {
    let event = calendar("DTSTART:20260923T120000\nRRULE:FREQ=DAILY;COUNT=2");
    let key = |source: &ForeignObjectRef, zone| {
        occurrences_on(source, Available, &event, date(2026, 9, 23), zone)
            .unwrap()
            .remove(0)
            .key
    };
    let original = key(&source(), "UTC");
    let mut other = source();
    other.dav_uid = Some("new-correlation".into());
    assert_eq!(original, key(&other, STOCKHOLM));
    other.source_space_id = "family".into();
    assert_ne!(original, key(&other, "UTC"));
    other = source();
    other.upstream_account_fingerprint = "cd".repeat(32);
    assert_ne!(original, key(&other, "UTC"));
    other = source();
    other.source_object_id = "another".into();
    assert_ne!(original, key(&other, "UTC"));
}

#[test]
fn inactive_and_unavailable_sources_have_different_outcomes() {
    let query = |state: SourceAvailability, fields| {
        occurrences_on(
            &source(),
            state,
            &calendar(fields),
            date(2026, 9, 23),
            "UTC",
        )
    };
    for state in [Archived, Deleted] {
        assert!(query(state, "DTSTART:20260923T120000Z").unwrap().is_empty());
    }
    assert!(query(
        Available,
        "STATUS:cancelled\nDTSTART:20260923T120000Z\nRRULE:FREQ=DAILY"
    )
    .unwrap()
    .is_empty());
    assert_eq!(
        query(Unavailable, "DTSTART:20260923T120000Z"),
        Err(Error::Unavailable)
    );
}

#[test]
fn invalid_or_unsupported_series_never_look_like_empty_days() {
    let query = |fields| {
        occurrences_on(
            &source(),
            Available,
            &calendar(fields),
            date(2026, 9, 23),
            "UTC",
        )
    };
    for fields in [
        "DTSTART:20260230T090000Z",
        "DTSTART:20260920T120000Z\nDTEND:20260920T110000Z",
        "DTSTART:20260920T120000Z\nDURATION:PT1H\nDTEND:20260920T130000Z",
        "DTSTART:20260920T120000Z\nRRULE:FREQ=DAILY;INTERVAL=0",
        "DTSTART:20260920T120000Z\nEND:VEVENT\nBEGIN:VEVENT\nUID:other\nDTSTART:20260923T120000Z",
    ] {
        assert_eq!(query(fields), Err(Error::Malformed), "{fields}");
    }
    assert_eq!(
        query("DTSTART:20260920T120000Z\nRRULE:FREQ=MONTHLY"),
        Err(Error::Unsupported)
    );
    assert_eq!(
        query("DTSTART;TZID=Unknown/City:20260920T120000"),
        Err(Error::UnsupportedZone)
    );
    assert_eq!(
        query("DTSTART:19000101T090000Z\nRRULE:FREQ=DAILY"),
        Err(Error::ExpansionLimit)
    );
}

#[test]
fn explicit_gap_identifiers_cannot_alias_the_real_slot_after_a_clock_jump() {
    let series = "DTSTART;TZID=Europe/Stockholm:20260328T033000\nRRULE:FREQ=DAILY;COUNT=3";
    let query = |fields: &str| {
        occurrences_on(
            &source(),
            Available,
            &calendar(fields),
            date(2026, 3, 29),
            "UTC",
        )
    };
    assert_eq!(query(series).unwrap()[0].start, utc("2026-03-29T01:30:00Z"));
    for field in [
        "EXDATE;TZID=Europe/Stockholm:20260329T023000",
        "RDATE;TZID=Europe/Stockholm:20260329T023000",
        "END:VEVENT\nBEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID;TZID=Europe/Stockholm:20260329T023000\nDTSTART:20260329T120000Z",
    ] {
        assert_eq!(query(&format!("{series}\n{field}")), Err(Error::Unsupported), "{field}");
    }
    assert!(query(&format!(
        "{series}\nEXDATE;TZID=Europe/Stockholm:20260329T033000"
    ))
    .unwrap()
    .is_empty());
}

#[test]
fn gap_starts_are_unsupported_before_dtend_can_mask_them() {
    let gap = "DTSTART;TZID=Europe/Stockholm:20260329T023000\n\
               DTEND;TZID=Europe/Stockholm:20260329T033000";
    let moved = format!(
        "DTSTART;TZID=Europe/Stockholm:20260328T090000\nRRULE:FREQ=DAILY;COUNT=2\n\
         END:VEVENT\nBEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID:20260329T070000Z\n{gap}"
    );
    for fields in [gap, &moved] {
        assert_eq!(
            occurrences_on(
                &source(),
                Available,
                &calendar(fields),
                date(2026, 3, 29),
                STOCKHOLM,
            ),
            Err(Error::Unsupported)
        );
    }
}

#[test]
fn duration_uses_icalendar_units_even_when_values_are_zero_or_lowercase() {
    let query = |start, duration| {
        occurrences_on(
            &source(),
            Available,
            &calendar(&format!("DTSTART{start}\nDURATION:{duration}")),
            date(2026, 9, 23),
            "UTC",
        )
    };
    let timed = ":20260923T090000Z";
    let date_only = ";VALUE=DATE:20260923";
    for bad in [
        "P1wT1H", "P1Wt1h", "P0Y1D", "P0M1D", "P1W1D", "PT1.5H", "PT1H2S", "PT0M", "P1DT",
    ] {
        assert_eq!(query(timed, bad), Err(Error::Malformed), "{bad}");
    }
    assert_eq!(query(date_only, "P1Dt0s"), Err(Error::Malformed));
    assert_eq!(
        query(timed, "pt1h").unwrap()[0].end,
        utc("2026-09-23T10:00:00Z")
    );
    assert_eq!(
        query(timed, "PT30M").unwrap()[0].end,
        utc("2026-09-23T09:30:00Z")
    );
    assert_eq!(
        query(date_only, "+p1w").unwrap()[0].end,
        utc("2026-09-30T00:00:00Z")
    );
}

#[test]
fn unsupported_rules_and_orphan_overrides_fail_closed() {
    let series = "DTSTART:20260923T090000Z\nRRULE:FREQ=DAILY;COUNT=2";
    let query = |extra| {
        occurrences_on(
            &source(),
            Available,
            &calendar(&format!("{series}\n{extra}")),
            date(2026, 9, 23),
            "UTC",
        )
    };
    for extra in [
        "RDATE;VALUE=PERIOD:20260924T090000Z/PT1H",
        "END:VEVENT\nBEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID:20260924T090000Z\nEXRULE:FREQ=DAILY\nSTATUS:CANCELLED",
        "END:VEVENT\nBEGIN:VEVENT\nUID:meeting\nRECURRENCE-ID;RANGE=THISANDFUTURE:20260924T090000Z\nSTATUS:CANCELLED",
    ] {
        assert_eq!(query(extra), Err(Error::Unsupported), "{extra}");
    }
    assert_eq!(
        query(
            "END:VEVENT\nBEGIN:VEVENT\nUID:meeting\n\
             RECURRENCE-ID:20260925T090000Z\nSTATUS:CANCELLED"
        ),
        Err(Error::Malformed)
    );
    let many = vec!["20260923T090000Z"; 4097].join(",");
    assert_eq!(query(&format!("RDATE:{many}")), Err(Error::ExpansionLimit));
    let embedded = Calendar::parse(&format!(
        "BEGIN:VCALENDAR\nBEGIN:VTIMEZONE\nTZID:Custom\nEND:VTIMEZONE\n\
         BEGIN:VEVENT\nUID:meeting\n{series}\nEND:VEVENT\nEND:VCALENDAR\n"
    ))
    .unwrap();
    assert_eq!(
        occurrences_on(&source(), Available, &embedded, date(2026, 9, 23), "UTC"),
        Err(Error::Unsupported)
    );
}
