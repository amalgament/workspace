//! Under prepaid credit an agent's stored key is never used: its turns run on
//! credits through the gateway, admitted like any other turn.

use std::sync::atomic::{AtomicUsize, Ordering};

use agent_api_keys::domain::{
    AgentKeyCipher, AgentKeyError, AgentKeyRepo, AgentKeyService, AgentKeyStatus, AgentOwner,
    EncryptedProviderApiKey, KeyPlans, KeyedAgent, ModelProvider, ProviderApiKey, StoredAgentKey,
};

use super::*;

/// One stored Anthropic key, for an in-memory agent its session's owner owns.
struct StoredKey {
    reads: Arc<AtomicUsize>,
}

fn encrypted() -> EncryptedProviderApiKey {
    EncryptedProviderApiKey {
        key_ciphertext: vec![1],
        encryption_version: 1,
        kms_key_id: "kms".to_owned(),
    }
}

#[async_trait::async_trait]
impl AgentKeyRepo for StoredKey {
    async fn upsert(
        &self,
        _bot_id: macro_uuid::Uuid,
        _provider: ModelProvider,
        _encrypted: &EncryptedProviderApiKey,
        _key_prefix: &str,
    ) -> agent_api_keys::domain::Result<AgentKeyStatus> {
        Err(AgentKeyError::Storage(anyhow::anyhow!("turns never save")))
    }

    async fn status(
        &self,
        _bot_id: macro_uuid::Uuid,
    ) -> agent_api_keys::domain::Result<Option<AgentKeyStatus>> {
        Ok(None)
    }

    async fn delete(&self, _bot_id: macro_uuid::Uuid) -> agent_api_keys::domain::Result<bool> {
        Ok(false)
    }

    async fn stored(
        &self,
        bot_id: macro_uuid::Uuid,
    ) -> agent_api_keys::domain::Result<Option<StoredAgentKey>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(Some(StoredAgentKey {
            agent: KeyedAgent {
                bot_id,
                owner: AgentOwner::User(
                    MacroUserIdStr::try_from_email("owner@macro.com").expect("a valid user id"),
                ),
                harness: "in-memory".to_owned(),
                model: "anthropic/claude-sonnet-5-5".to_owned(),
            },
            provider: ModelProvider::Anthropic,
            encrypted: encrypted(),
        }))
    }

    async fn is_team_member(
        &self,
        _user: &MacroUserIdStr<'_>,
        _team_id: macro_uuid::Uuid,
    ) -> agent_api_keys::domain::Result<bool> {
        Ok(false)
    }
}

struct PlainCipher;

#[async_trait::async_trait]
impl AgentKeyCipher for PlainCipher {
    async fn encrypt(
        &self,
        _bot_id: macro_uuid::Uuid,
        _key: &ProviderApiKey,
    ) -> agent_api_keys::domain::Result<EncryptedProviderApiKey> {
        Ok(encrypted())
    }

    async fn decrypt(
        &self,
        _bot_id: macro_uuid::Uuid,
        provider: ModelProvider,
        _encrypted: &EncryptedProviderApiKey,
    ) -> agent_api_keys::domain::Result<ProviderApiKey> {
        ProviderApiKey::parse(provider, "sk-ant-api03-abc").map_err(|_| AgentKeyError::Cipher)
    }
}

/// A paid plan: on its own it would let the agent run on its key.
struct PaidPlan;

#[async_trait::async_trait]
impl KeyPlans for PaidPlan {
    async fn allows_keys(&self, _owner: &AgentOwner) -> agent_api_keys::domain::Result<bool> {
        Ok(true)
    }
}

/// Run one turn of an agent with a stored key, returning the bot id the
/// engine ran the turn's key for, how often admission was asked, and how
/// often the stored key was read.
async fn one_keyed_turn(prepaid: bool) -> (Option<macro_uuid::Uuid>, usize, usize) {
    let engine = Arc::new(ScriptedEngine::new(vec![StreamPart::Content(
        "reply".into(),
    )]));
    let admission = Arc::new(TestAdmission::new(Ok(())));
    let reads = Arc::new(AtomicUsize::new(0));
    let repo = StoredKey {
        reads: Arc::clone(&reads),
    };
    let keys = AgentKeyService::new(repo, PlainCipher, PaidPlan).with_prepaid_credit(prepaid);
    let bot = bot_id::BotId::new_from_uuid(macro_uuid::generate_uuid_v7());

    record(
        engine.clone(),
        admission.clone(),
        Arc::new(crate::testing::TestModelAccess::paid()),
        Arc::new(keys),
        async |connection, session, state| {
            be_agent(&state, bot);
            connection
                .send_request(text_prompt(&session, "hello"))
                .block_task()
                .await
                .expect("the turn runs");
        },
    )
    .await;

    let admitted = admission.calls.lock().unwrap().len();
    (
        engine.requests()[0].agent_key,
        admitted,
        reads.load(Ordering::SeqCst),
    )
}

#[tokio::test]
async fn prepaid_credit_runs_a_keyed_agent_on_credits_through_the_gateway() {
    let (agent_key, admitted, reads) = one_keyed_turn(false).await;
    assert!(agent_key.is_some(), "without prepaid credit the key is used");
    assert_eq!(admitted, 0);
    assert!(reads > 0);

    let (agent_key, admitted, reads) = one_keyed_turn(true).await;
    assert_eq!(agent_key, None, "the turn carries no provider key");
    assert_eq!(admitted, 1, "the turn is admitted against credits");
    assert_eq!(reads, 0, "the stored key is never read");
}
