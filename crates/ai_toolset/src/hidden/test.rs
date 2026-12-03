use super::*;

#[test]
fn hidden_names_are_dropped_in_order() {
    let mut names = vec!["A", "Hidden", "B"];
    retain_visible(&mut names, &["Hidden"], |name| name);
    assert_eq!(names, vec!["A", "B"]);
    retain_visible(&mut names, &[], |name| name);
    assert_eq!(names, vec!["A", "B"]);
}

#[tokio::test]
async fn without_a_rule_nothing_is_hidden() {
    let user = MacroUserIdStr::try_from("macro|someone@example.com".to_owned()).unwrap();
    assert!(hidden_for(&user).await.is_empty());
}
