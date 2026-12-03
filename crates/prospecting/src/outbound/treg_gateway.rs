//! [`DataGateway`] over treg with the platform key.

use treg_client::{Charge, TregCall, TregClient, TregEndpoint, TregError};

use crate::domain::ports::{CallOutcome, DataGateway};
use crate::domain::recipes::DataCall;

#[cfg(test)]
mod test;

/// treg as prospecting's data gateway.
#[derive(Debug, Clone)]
pub struct TregGateway {
    client: TregClient,
}

impl TregGateway {
    /// Wrap a client.
    #[must_use]
    pub fn new(client: TregClient) -> Self {
        Self { client }
    }
}

/// What treg reported a call cost, in micro-dollars. An unmetered call
/// reports nothing (0); an asynchronous one counts at what treg reserved.
fn cost(charge: Charge) -> u64 {
    match charge {
        Charge::Reported(micros) | Charge::Reserved(micros) => micros,
        Charge::NotReported => 0,
    }
}

impl DataGateway for TregGateway {
    fn configured(&self) -> bool {
        self.client.configured()
    }

    async fn call(&self, call: &DataCall) -> CallOutcome {
        let Ok(endpoint) = TregEndpoint::new(call.endpoint) else {
            // A recipe names its endpoint as a constant; nothing was sent.
            return CallOutcome::Unavailable { sent: false };
        };
        let request = TregCall {
            endpoint,
            query: Vec::new(),
            body: Some(call.body.clone()),
            route_max_cost_micros: call.route_max_cost_micros,
        };
        match self.client.call(&request).await {
            Ok(answer) => CallOutcome::Answered {
                body: answer.body,
                cost_micros: cost(answer.charge),
            },
            Err(TregError::Refused { charge, status, message }) => {
                tracing::warn!(endpoint = call.endpoint, status, message, "treg refused a research call");
                CallOutcome::Refused {
                    cost_micros: cost(charge),
                }
            }
            Err(TregError::Unavailable { sent, message }) => {
                tracing::warn!(endpoint = call.endpoint, sent, message, "treg could not be reached");
                CallOutcome::Unavailable { sent }
            }
            // An answer we cannot read was still a call treg ran.
            Err(TregError::Decode(message)) => {
                tracing::warn!(endpoint = call.endpoint, message, "treg answered an unreadable body");
                CallOutcome::Unavailable { sent: true }
            }
            Err(TregError::NotConfigured | TregError::BadEndpoint(_)) => {
                CallOutcome::Unavailable { sent: false }
            }
        }
    }
}
