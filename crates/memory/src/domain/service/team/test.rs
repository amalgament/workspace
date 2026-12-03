use super::super::test::{Generator, Judge, Repo, active};
use super::*;
use std::sync::Arc;

const TEAM: Uuid = Uuid::from_u128(1);

/// One team; `admins` are admins, `members` plain members.
struct Roles {
    admins: Vec<&'static str>,
    members: Vec<&'static str>,
}
#[async_trait::async_trait]
impl MemoryTeams for Roles {
    async fn members(&self, _: &MacroUserIdStr<'_>) -> Result<Vec<(Uuid, Vec<String>)>> {
        let everyone = self.admins.iter().chain(&self.members);
        Ok(vec![(TEAM, everyone.map(|u| (*u).to_owned()).collect())])
    }
    async fn role(&self, team: Uuid, user: &MacroUserIdStr<'_>) -> Result<Option<TeamMemoryRole>> {
        if team != TEAM {
            return Ok(None);
        }
        if self.admins.contains(&user.as_ref()) {
            return Ok(Some(TeamMemoryRole::Admin));
        }
        if self.members.contains(&user.as_ref()) {
            return Ok(Some(TeamMemoryRole::Member));
        }
        Ok(None)
    }
}

const ADMIN: &str = "macro|admin@example.com";
const MEMBER: &str = "macro|member@example.com";
const STRANGER: &str = "macro|stranger@example.com";

fn user(id: &'static str) -> MacroUserIdStr<'static> {
    MacroUserIdStr::parse_from_str(id).unwrap()
}

fn service(repo: Repo, judge: Arc<Judge>) -> MemoryServiceImpl<Repo> {
    MemoryServiceImpl::new(
        repo,
        Arc::new(Generator::default()),
        judge,
        Arc::new(Roles {
            admins: vec![ADMIN],
            members: vec![MEMBER],
        }),
        active(),
    )
}

fn insert(line: usize, content: &str) -> MemoryEdit {
    MemoryEdit::Insert {
        line,
        content: content.to_owned(),
    }
}

#[tokio::test]
async fn any_member_adds_a_line_and_its_review_is_for_team_memory() {
    let repo = Repo::default();
    let judge = Arc::new(Judge::default());
    let service = service(repo.clone(), judge.clone());
    let memory = service
        .edit_team_memory(user(MEMBER), None, 0, &insert(1, "We sell mortgages"))
        .await
        .unwrap();
    assert_eq!(memory.content, "We sell mortgages");
    assert_eq!(memory.revision, 1);
    assert_eq!(*judge.kinds.lock().unwrap(), [MemoryKind::Team]);
    // A member does not see the admins' review queue.
    assert!(memory.proposals.is_empty());
    assert!(matches!(
        service
            .edit_team_memory(user(STRANGER), Some(TEAM), 1, &insert(2, "Not mine"))
            .await,
        Err(MemoryError::NotTeamMember)
    ));
}

#[tokio::test]
async fn only_an_admin_deletes_or_replaces_a_line() {
    let repo = Repo::default();
    repo.0.lock().unwrap().team = TeamMemoryDocument {
        content: "We sell mortgages\nQuotes go out by hand".into(),
        revision: 3,
    };
    let service = service(repo.clone(), Arc::new(Judge::default()));
    for edit in [
        MemoryEdit::Delete { line: 2 },
        MemoryEdit::Replace {
            line: 2,
            content: "Quotes go out from the Quotes app".into(),
        },
    ] {
        assert!(matches!(
            service.edit_team_memory(user(MEMBER), None, 3, &edit).await,
            Err(MemoryError::AdminOnly)
        ));
    }
    assert_eq!(repo.0.lock().unwrap().team.revision, 3);
    let memory = service
        .edit_team_memory(user(ADMIN), None, 3, &MemoryEdit::Delete { line: 2 })
        .await
        .unwrap();
    assert_eq!(memory.content, "We sell mortgages");
    assert_eq!(
        repo.0.lock().unwrap().team_events,
        [TeamMemoryAction::Delete]
    );
}

#[tokio::test]
async fn a_proposal_is_saved_only_when_an_admin_accepts_it() {
    let repo = Repo::default();
    let service = service(repo.clone(), Arc::new(Judge::default()));
    let proposal = service
        .propose_team_memory(user(MEMBER), None, "A file is a loan file")
        .await
        .unwrap();
    // Proposed is not saved: team memory and the prompt stay empty.
    assert_eq!(repo.0.lock().unwrap().team.content, "");
    assert!(service.get_memory(user(MEMBER)).await.unwrap().is_none());

    assert!(matches!(
        service
            .decide_team_memory_proposal(user(MEMBER), proposal.id, true)
            .await,
        Err(MemoryError::AdminOnly)
    ));
    let queue = service.team_memory(&user(ADMIN), None).await.unwrap();
    assert_eq!(queue.proposals, [proposal.clone()]);

    let memory = service
        .decide_team_memory_proposal(user(ADMIN), proposal.id, true)
        .await
        .unwrap();
    assert_eq!(memory.content, "A file is a loan file");
    assert!(memory.proposals.is_empty());
    let prompt = service.get_memory(user(MEMBER)).await.unwrap().unwrap();
    assert!(prompt.starts_with("# Team memory"), "{prompt}");
    assert!(prompt.contains("1: A file is a loan file"), "{prompt}");

    // Deciding again changes nothing.
    assert!(matches!(
        service
            .decide_team_memory_proposal(user(ADMIN), proposal.id, true)
            .await,
        Err(MemoryError::ProposalNotFound)
    ));
    assert_eq!(repo.0.lock().unwrap().team.revision, 1);
}

#[tokio::test]
async fn a_dismissed_proposal_never_reaches_team_memory() {
    let repo = Repo::default();
    let service = service(repo.clone(), Arc::new(Judge::default()));
    let proposal = service
        .propose_team_memory(user(MEMBER), None, "Our CFO prefers mornings")
        .await
        .unwrap();
    service
        .decide_team_memory_proposal(user(ADMIN), proposal.id, false)
        .await
        .unwrap();
    assert_eq!(repo.0.lock().unwrap().team.revision, 0);
    assert!(repo.0.lock().unwrap().team_events.is_empty());
}

#[tokio::test]
async fn a_proposal_that_fails_review_is_not_queued() {
    let repo = Repo::default();
    let judge = Arc::new(Judge {
        reject: true,
        ..Default::default()
    });
    let service = service(repo.clone(), judge);
    assert!(matches!(
        service
            .propose_team_memory(user(MEMBER), None, "password is hunter2")
            .await,
        Err(MemoryError::Rejected(_))
    ));
    assert!(repo.0.lock().unwrap().proposals.is_empty());
}

#[tokio::test]
async fn a_member_of_several_teams_names_the_team() {
    struct TwoTeams;
    #[async_trait::async_trait]
    impl MemoryTeams for TwoTeams {
        async fn members(&self, _: &MacroUserIdStr<'_>) -> Result<Vec<(Uuid, Vec<String>)>> {
            Ok(vec![(TEAM, vec![]), (Uuid::from_u128(2), vec![])])
        }
        async fn role(&self, _: Uuid, _: &MacroUserIdStr<'_>) -> Result<Option<TeamMemoryRole>> {
            Ok(Some(TeamMemoryRole::Member))
        }
    }
    let service = MemoryServiceImpl::new(
        Repo::default(),
        Arc::new(Generator::default()),
        Arc::new(Judge::default()),
        Arc::new(TwoTeams),
        active(),
    );
    assert!(matches!(
        service.team_memory(&user(MEMBER), None).await,
        Err(MemoryError::TeamRequired)
    ));
    service
        .team_memory(&user(MEMBER), Some(TEAM))
        .await
        .unwrap();
}

/// Daily generation reads a member's work but saves nothing to their
/// personal memory or to team memory, and proposes nothing: personal memory
/// changes only on request, team memory only on request or an admin's
/// acceptance.
#[tokio::test]
async fn generation_never_saves_personal_or_team_memory() {
    let repo = Repo::default();
    let date = chrono::NaiveDate::from_ymd_opt(2026, 6, 17).unwrap();
    repo.0.lock().unwrap().snapshot.through_date = Some(date - chrono::Duration::days(1));
    repo.0.lock().unwrap().explicit.content = "Signs emails Drew".into();
    let service = service(repo.clone(), Arc::new(Judge::default()));
    service.refresh(user(MEMBER), date).await.unwrap();
    let data = repo.0.lock().unwrap();
    assert_eq!(data.snapshot.through_date, Some(date));
    assert_eq!(data.explicit.content, "Signs emails Drew");
    assert_eq!(data.explicit.revision, 0);
    assert_eq!(data.team, TeamMemoryDocument::default());
    assert!(data.proposals.is_empty());
}

/// The platform's answer for each person, as admission sees it: a member
/// with credit and a listed staff (support) seat are admitted, a member
/// without credit is not. Records every feature asked.
struct SeatAdmission(std::sync::Mutex<Vec<(String, ai_usage::AiFeature)>>);
impl ai_billing::domain::admission::AiAdmissionService for SeatAdmission {
    fn admit<'a>(
        &'a self,
        user: &'a MacroUserIdStr<'_>,
        feature: ai_usage::AiFeature,
    ) -> ai_billing::domain::admission::AdmissionFuture<'a> {
        Box::pin(async move {
            self.0
                .lock()
                .unwrap()
                .push((user.as_ref().to_owned(), feature));
            if user.as_ref() == STRANGER {
                Err(ai_billing::AiAdmissionError::Denied(
                    ai_billing::DenyReason::AllowanceExhausted,
                ))
            } else {
                Ok(())
            }
        })
    }
}

/// Under prepaid AI every memory write is admitted (as `Memory`) before its
/// privacy review. A member with credit and a staff seat (`ADMIN` stands in
/// for the support seat) can edit their memory and propose team memory; a
/// person refused admission writes nothing and is never reviewed.
#[tokio::test]
async fn admitted_seats_edit_memory_and_propose_team_memory() {
    let admission = Arc::new(SeatAdmission(std::sync::Mutex::default()));
    for seat in [MEMBER, ADMIN] {
        let repo = Repo::default();
        let judge = Arc::new(Judge::default());
        let service = service(repo.clone(), judge.clone()).with_admission(admission.clone());
        let saved = service
            .update_memory(user(seat), 0, &insert(1, "Prefers short replies"))
            .await
            .unwrap();
        assert_eq!(saved.content, "Prefers short replies", "{seat}");
        service
            .propose_team_memory(user(seat), None, "A file is a loan file")
            .await
            .unwrap();
        assert_eq!(judge.reviews(), 2, "{seat}");
    }
    assert!(
        admission
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|(_, feature)| *feature == ai_usage::AiFeature::Memory)
    );

    let repo = Repo::default();
    let judge = Arc::new(Judge::default());
    let refused = MemoryServiceImpl::new(
        repo.clone(),
        Arc::new(Generator::default()),
        judge.clone(),
        Arc::new(Roles {
            admins: vec![],
            members: vec![STRANGER],
        }),
        active(),
    )
    .with_admission(admission.clone());
    assert!(
        refused
            .update_memory(user(STRANGER), 0, &insert(1, "Anything"))
            .await
            .is_err()
    );
    assert!(
        refused
            .propose_team_memory(user(STRANGER), None, "Anything")
            .await
            .is_err()
    );
    assert_eq!(judge.reviews(), 0);
    assert_eq!(repo.0.lock().unwrap().writes, 0);
}
