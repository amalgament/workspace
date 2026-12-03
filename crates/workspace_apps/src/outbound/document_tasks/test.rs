//! A task an app action makes starts like one the person makes.

use super::*;

#[test]
fn the_due_date_property_is_the_system_one() {
    assert_eq!(
        DUE_DATE_PROPERTY_ID,
        system_properties::SystemPropertyKey::DueDate.uuid().to_string()
    );
}

#[test]
fn a_task_is_assigned_to_its_viewer_not_started_and_due_when_asked() {
    let user = MacroUserIdStr::try_from("macro|ada@example.com".to_owned()).expect("user id");
    let task = NewAppTask {
        title: "Follow up".to_owned(),
        markdown: String::new(),
        due_date: chrono::NaiveDate::from_ymd_opt(2026, 12, 1),
        team_id: None,
        acting_bot: None,
    };
    let ids: Vec<String> = task_properties(&user, &task)
        .into_iter()
        .map(|property| property.property_id)
        .collect();
    assert_eq!(
        ids,
        [ASSIGNEES_PROPERTY_ID, STATUS_PROPERTY_ID, DUE_DATE_PROPERTY_ID]
    );
    let undated = NewAppTask {
        due_date: None,
        ..task
    };
    assert_eq!(task_properties(&user, &undated).len(), 2);
}
