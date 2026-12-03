//! The sandbox for worker runs: code execution's Deno runner, on its own
//! slots, with one network destination (this host's worker routes).

use std::collections::BTreeMap;

use async_trait::async_trait;
use code_execution::domain::{
    EventKind, ExecuteRequest, ExecutionService, Outcome, RunEnvironment, SdkEndpoints,
    WorkerContext,
};
use tokio_util::sync::CancellationToken;

use crate::domain::run::models::{MAX_KEPT_BYTES, ProgramRun, RunStatus};
use crate::domain::run::ports::{Program, ProgramRunner};

/// Worker runs on an execution service of their own, so they never take
/// the slots chat's code mode uses.
pub struct WorkerSandbox {
    executor: ExecutionService,
    /// Base URL of this host's worker-run routes, and nothing else.
    routes: String,
}

impl WorkerSandbox {
    /// `executor` must be a service built only for workers; `routes` is the
    /// one address its programs may reach.
    pub fn new(executor: ExecutionService, routes: String) -> Self {
        Self { executor, routes }
    }
}

fn failed(started: bool, message: impl Into<String>, logs: String) -> ProgramRun {
    ProgramRun {
        started,
        status: RunStatus::Failed,
        result: None,
        error: Some(message.into()),
        logs,
    }
}

#[async_trait]
impl ProgramRunner for WorkerSandbox {
    #[tracing::instrument(name = "workers.sandbox", skip_all, fields(run_id = %program.run_id, started, outcome), )]
    async fn run(&self, program: Program, cancel: CancellationToken) -> ProgramRun {
        let environment = RunEnvironment {
            token: program.token,
            trace_headers: BTreeMap::new(),
            session_id: None,
            execution_id: None,
            // A worker reaches its run routes only; it builds no web app links.
            endpoints: SdkEndpoints {
                hosts: BTreeMap::from([("worker".to_owned(), self.routes.clone())]),
                web_app_url: String::new(),
            },
            unattended: None,
            input: Some(program.input),
            worker: Some(WorkerContext {
                base_url: self.routes.clone(),
                run_id: program.run_id,
            }),
        };
        let timeout_ms = u64::try_from(program.time_limit.as_millis()).unwrap_or(u64::MAX);
        let mut handle = match self.executor.execute(
            ExecuteRequest {
                source: program.source,
                timeout_ms,
            },
            environment,
        ) {
            Ok(handle) => handle,
            Err(error) => {
                return failed(false, format!("could not start: {error}"), String::new());
            }
        };
        let mut started = false;
        let mut logs = String::new();
        let mut cancelled = false;
        let span = tracing::Span::current();
        loop {
            tokio::select! {
                biased;
                () = cancel.cancelled(), if !cancelled => {
                    cancelled = true;
                    handle.cancellation.cancel();
                }
                event = handle.events.recv() => match event.map(|event| event.kind) {
                    Some(EventKind::Started) => started = true,
                    Some(EventKind::Log { level, message }) => {
                        if logs.len() < MAX_KEPT_BYTES {
                            logs.push_str(&format!("[{level:?}] {message}\n"));
                        }
                    }
                    Some(EventKind::Queued | EventKind::Progress { .. }) => {}
                    Some(EventKind::Finished { outcome }) => {
                        span.record("started", started);
                        let run = match outcome {
                            Outcome::Succeeded { value } => ProgramRun {
                                started,
                                status: RunStatus::Succeeded,
                                result: Some(value),
                                error: None,
                                logs,
                            },
                            Outcome::Failed { error } => failed(started, error.message, logs),
                            Outcome::Cancelled => ProgramRun {
                                started,
                                status: RunStatus::Cancelled,
                                result: None,
                                error: Some("the run was stopped".to_owned()),
                                logs,
                            },
                            Outcome::TimedOut => ProgramRun {
                                started,
                                status: RunStatus::TimedOut,
                                result: None,
                                error: Some("the run reached its time limit".to_owned()),
                                logs,
                            },
                        };
                        span.record("outcome", run.status.as_ref());
                        return run;
                    }
                    None => {
                        return failed(started, "the sandbox stopped before the run ended", logs);
                    }
                }
            }
        }
    }
}
