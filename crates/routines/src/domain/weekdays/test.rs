use super::*;
use crate::domain::{RoutineConfiguration, RoutineSchedule, RoutineTrigger};
use chrono::{DateTime, Datelike, TimeZone, Utc, Weekday};
use chrono_tz::America::Denver;

fn cron(expression: &str, timezone: &str) -> Result<(String, String)> {
    RoutineSchedule::Cron {
        expression: expression.into(),
        timezone: timezone.into(),
    }
    .cron(Utc.with_ymd_and_hms(2026, 11, 21, 0, 0, 0).unwrap())
}

#[test]
fn a_weekday_number_is_refused_naming_the_days() {
    for expression in [
        "0 0 8 * * 5",
        "0 0 9 * * 1-5",
        "0 0 9 * * MON,3",
        "0 0 9 * * 0",
    ] {
        let error = cron(expression, "America/Denver").unwrap_err().to_string();
        assert!(error.contains("uses numbers"), "{expression}: {error}");
        assert!(
            error.contains("SUN, MON, TUE, WED, THU, FRI, SAT"),
            "{error}"
        );
        assert!(
            error.contains("`0 0 8 * * FRI` runs every Friday"),
            "{error}"
        );
    }
}

#[test]
fn names_ranges_lists_steps_and_wildcards_are_accepted() {
    for expression in [
        "0 0 8 * * FRI",
        "0 0 9 * * MON-FRI",
        "0 0 9 * * mon,wed,fri",
        "0 0 9 * * MON-FRI/2",
        "0 0 9 * * */2",
        "0 0 9 * * *",
        "0 0 9 1 * ?",
        "0 30 14 3 11 * 2027",
    ] {
        cron(expression, "UTC").unwrap_or_else(|error| panic!("{expression}: {error}"));
    }
}

#[test]
fn fri_next_runs_are_fridays_at_eight_in_denver() {
    let (schedule, timezone) = cron("0 0 8 * * FRI", "America/Denver").unwrap();
    assert_eq!(timezone, "America/Denver");
    let after = Utc.with_ymd_and_hms(2026, 11, 21, 0, 0, 0).unwrap();
    let runs: Vec<_> = schedule
        .parse::<cron::Schedule>()
        .unwrap()
        .after(&after.with_timezone(&Denver))
        .take(3)
        .collect();
    for run in &runs {
        assert_eq!(run.weekday(), Weekday::Fri, "{run}");
        assert_eq!(run.format("%H:%M").to_string(), "08:00");
    }
    assert_eq!(runs[0].date_naive().to_string(), "2026-11-27");
}

fn firings(expression: &str) -> Vec<DateTime<Utc>> {
    expression
        .parse::<cron::Schedule>()
        .unwrap()
        .after(&Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap())
        .take(400)
        .collect()
}

#[test]
fn saved_numbers_read_back_as_the_names_they_run_on() {
    for (saved, named) in [
        ("0 0 9 * * 2-6", "0 0 9 * * MON-FRI"),
        ("0 0 9 * * 2,3,4,5,6", "0 0 9 * * MON,TUE,WED,THU,FRI"),
        ("0 0 8 * * 5", "0 0 8 * * THU"),
        ("0 0 9 * * 1,7", "0 0 9 * * SUN,SAT"),
        ("0 0 9 * * 1-7/2", "0 0 9 * * SUN-SAT/2"),
        ("0 0 9 * * */2", "0 0 9 * * */2"),
        ("0 0 9 * * *", "0 0 9 * * *"),
        ("0 0 9 * * MON-FRI", "0 0 9 * * MON-FRI"),
        ("0 0 9 * * 2 2027", "0 0 9 * * MON 2027"),
    ] {
        assert_eq!(with_weekday_names(saved), named);
        // The same firings, so reading and sending back moves nothing.
        assert_eq!(firings(saved), firings(named), "{saved}");
        require_weekday_names(named).unwrap();
    }
    // Anything that does not convert cleanly is left as saved.
    assert_eq!(with_weekday_names("0 0 9 * *"), "0 0 9 * *");
}

#[test]
fn a_saved_numeric_routine_reads_back_named_and_updates_on_the_same_days() {
    let trigger = serde_json::json!({ "type": "cron", "schedule": "0 0 9 * * 2-6", "timezone": "America/Denver" });
    let task = serde_json::json!({ "steps": [{ "type": "agent", "model": "m", "instructions": "Sum up" }] });
    let configuration = RoutineConfiguration::from_saved("Brief", &trigger, &task).unwrap();
    let [RoutineTrigger::Cron { expression, .. }] = configuration.triggers.as_slice() else {
        panic!("one cron trigger");
    };
    assert_eq!(expression, "0 0 9 * * MON-FRI");
    let written = configuration.trigger(Utc::now()).unwrap();
    let schedule = written["schedule"].as_str().unwrap();
    assert_eq!(firings(schedule), firings("0 0 9 * * 2-6"));
}
