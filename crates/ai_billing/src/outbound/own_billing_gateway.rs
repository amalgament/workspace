//! Amalgament: the payment gateway as a deployment runs it.
//!
//! Settlement trusts persisted state: a payer row with automatic reload
//! armed makes it reserve a reload and collect it through the gateway,
//! whatever routes the host serves. Where the deployment does not bill
//! through its own Stripe account, [`OwnBillingPaymentGateway`] refuses
//! every operation before the wrapped gateway is reached, so no checkout,
//! invoice or payment can start from a restored, imported or hand-changed
//! row. Settlement itself keeps running: a refused reload is marked failed,
//! automatic reloads are paused for that payer, and the usage is taken from
//! prepaid credit.

use crate::domain::{
    BillingError, BillingPeriod, CreditCheckoutRequest, CreditReloadRequest, InvoicePayment,
    InvoiceVoid, OverageChargeRequest, PaymentGateway, Result, SubscriptionScope,
};
use macro_uuid::Uuid;

/// `inner` where the deployment bills through its own Stripe account
/// (`own_billing`), as upstream wires it; elsewhere a gateway that refuses
/// everything that would charge, invoice, void or read a card, and answers
/// that it has no subscription period to read. `inner` is never called.
#[derive(Debug, Clone)]
pub struct OwnBillingPaymentGateway<P> {
    inner: P,
    own_billing: bool,
}

impl<P> OwnBillingPaymentGateway<P> {
    /// Wrap `inner`, refusing unless `own_billing`.
    pub fn new(inner: P, own_billing: bool) -> Self {
        Self { inner, own_billing }
    }

    fn refused<T>() -> Result<T> {
        Err(BillingError::Payment(anyhow::anyhow!(
            "this deployment does not bill through its own Stripe account"
        )))
    }
}

impl<P: PaymentGateway> PaymentGateway for OwnBillingPaymentGateway<P> {
    async fn create_credit_checkout(&self, request: CreditCheckoutRequest) -> Result<String> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.create_credit_checkout(request).await
    }

    async fn open_overage_invoice(&self, request: OverageChargeRequest) -> Result<String> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.open_overage_invoice(request).await
    }

    async fn open_credit_reload_invoice(&self, request: CreditReloadRequest) -> Result<String> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.open_credit_reload_invoice(request).await
    }

    async fn pay_overage_invoice(
        &self,
        charge_id: Uuid,
        invoice_id: &str,
        scope: SubscriptionScope,
    ) -> Result<InvoicePayment> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner
            .pay_overage_invoice(charge_id, invoice_id, scope)
            .await
    }

    async fn void_credit_invoice(&self, invoice_id: &str) -> Result<InvoiceVoid> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.void_credit_invoice(invoice_id).await
    }

    async fn has_payment_method(
        &self,
        customer_id: &str,
        scope: SubscriptionScope,
    ) -> Result<bool> {
        if !self.own_billing {
            return Self::refused();
        }
        self.inner.has_payment_method(customer_id, scope).await
    }

    /// Not a refusal: settlement reads the period on every pass, and
    /// `Ok(None)` is the port's answer for a gateway that cannot read
    /// subscriptions, which meters the stored or fallback period.
    async fn subscription_period(
        &self,
        customer_id: &str,
        scope: SubscriptionScope,
    ) -> Result<Option<BillingPeriod>> {
        if !self.own_billing {
            return Ok(None);
        }
        self.inner.subscription_period(customer_id, scope).await
    }
}
