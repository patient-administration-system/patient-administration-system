//! billing — Account/Charge/Invoice/Payment service

use crate::db::sql::{Pool, Transact};
use std::sync::Arc;
use uuid::Uuid;

use crate::db::repositories::{
    audit::{AuditLogRepository, UserContext},
    billing::BillingRepository,
    outbox::OutboxRepository,
};
use crate::error::LogErr;
use crate::models::billing::{
    Account, AccountStatus, Charge, Invoice, InvoiceStatus, Payment, PaymentMethod,
};
use crate::models::{Iso4217, Money};
use crate::streaming::{DomainEvent, EventPublisher};
use crate::validation::validate_charge;
use crate::{Error, Result};

pub struct BillingService {
    db: Pool,
    publisher: Arc<dyn EventPublisher>,
}

/// Bundle of fields for posting a charge. Avoids a >7-argument service call.
#[derive(Debug, Clone)]
pub struct PostChargeInput {
    pub account_id: Uuid,
    pub code: String,
    pub description: String,
    pub amount: Money,
    pub encounter_id: Option<Uuid>,
    pub appointment_id: Option<Uuid>,
}

/// Whether `account` can take `charge`: it is open, and in the same currency. A charge by REST and one by HL7 v2 ask the
/// same (FND-58).
pub(crate) fn check_account_takes(account: &Account, charge: &Charge) -> Result<()> {
    if account.status != AccountStatus::Open {
        return Err(Error::conflict("cannot post a charge to a closed account"));
    }
    if account.currency != charge.amount.currency {
        return Err(Error::validation(format!(
            "charge currency {} does not match account currency {}",
            charge.amount.currency.0.as_str(),
            account.currency.0.as_str()
        )));
    }
    Ok(())
}

impl BillingService {
    pub fn new(db: Pool, publisher: Arc<dyn EventPublisher>) -> Self {
        Self { db, publisher }
    }

    pub async fn open_account(
        &self,
        person_id: Uuid,
        currency: Iso4217,
        ctx: &UserContext,
    ) -> Result<Account> {
        let ctx_clone = ctx.clone();
        let account = Account::new(person_id, currency);
        let account_clone = account.clone();
        let res = self
            .db
            .in_txn::<_, Account>(|txn| {
                Box::pin(async move {
                    if BillingRepository::lock_open_account(txn, person_id)
                        .await?
                        .is_some()
                    {
                        return Err(Error::conflict(format!(
                            "patient {person_id} already has an open account"
                        )));
                    }
                    let a = BillingRepository::create_account(txn, &account_clone).await?;
                    AuditLogRepository::log(
                        txn,
                        "account",
                        a.id,
                        "open",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&a)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "AccountOpened",
                        &serde_json::json!({ "account_id": a.id, "person_id": person_id }),
                    )
                    .await?;
                    Ok(a)
                })
            })
            .await?;
        self.publisher
            .publish(DomainEvent::new(
                "AccountOpened",
                serde_json::json!({ "account_id": res.id }),
            ))
            .await
            .log_warn("in-process event");
        Ok(res)
    }

    pub async fn close_account(&self, account_id: Uuid, ctx: &UserContext) -> Result<Account> {
        let ctx_clone = ctx.clone();
        let res = self
            .db
            .in_txn::<_, Account>(|txn| {
                Box::pin(async move {
                    let a = BillingRepository::close_account(txn, account_id).await?;
                    AuditLogRepository::log(
                        txn, "account", account_id, "close", None, None, &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "AccountClosed",
                        &serde_json::json!({ "account_id": account_id }),
                    )
                    .await?;
                    Ok(a)
                })
            })
            .await?;
        Ok(res)
    }

    pub async fn post_charge(&self, req: PostChargeInput, ctx: &UserContext) -> Result<Charge> {
        let PostChargeInput {
            account_id,
            code,
            description,
            amount,
            encounter_id,
            appointment_id,
        } = req;
        let mut charge = Charge::new(account_id, code, description, amount);
        charge.encounter_id = encounter_id;
        charge.appointment_id = appointment_id;
        validate_charge(&charge)?;
        let ctx_clone = ctx.clone();
        let charge_clone = charge.clone();
        let res = self
            .db
            .in_txn::<_, Charge>(|txn| {
                Box::pin(async move {
                    let account = BillingRepository::lock_account(txn, account_id).await?;
                    check_account_takes(&account, &charge_clone)?;
                    let c = BillingRepository::create_charge(txn, &charge_clone).await?;
                    AuditLogRepository::log(
                        txn,
                        "charge",
                        c.id,
                        "post",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&c)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "ChargePosted",
                        &serde_json::json!({ "charge_id": c.id, "account_id": account_id }),
                    )
                    .await?;
                    Ok(c)
                })
            })
            .await?;
        Ok(res)
    }

    pub async fn finalize_invoice(
        &self,
        account_id: Uuid,
        charge_ids: Vec<Uuid>,
        ctx: &UserContext,
    ) -> Result<Invoice> {
        if charge_ids.is_empty() {
            return Err(Error::validation(
                "at least one charge id is required for invoice finalization",
            ));
        }
        let mut unique_ids = std::collections::HashSet::new();
        for id in &charge_ids {
            if !unique_ids.insert(*id) {
                return Err(Error::validation(format!(
                    "duplicate charge id {id} in invoice finalization"
                )));
            }
        }
        let ctx_clone = ctx.clone();
        let res = self
            .db
            .in_txn::<_, Invoice>(|txn| {
                Box::pin(async move {
                    // Two invoices for one account are made one after the other, so the second sees what the first took.
                    BillingRepository::lock_account(txn, account_id).await?;
                    let all_charges =
                        BillingRepository::list_charges_for_account(txn, account_id).await?;
                    let existing_invoices =
                        BillingRepository::list_invoices_for_account(txn, account_id).await?;
                    let already_invoiced: std::collections::HashSet<Uuid> = existing_invoices
                        .into_iter()
                        .filter(|inv| inv.status != InvoiceStatus::Void)
                        .flat_map(|inv| inv.charge_ids)
                        .collect();
                    let selected: Vec<Charge> = all_charges
                        .into_iter()
                        .filter(|c| unique_ids.contains(&c.id))
                        .collect();
                    if selected.len() != unique_ids.len() {
                        return Err(Error::validation(
                            "one or more charge ids do not belong to this account",
                        ));
                    }
                    if selected.iter().any(|c| already_invoiced.contains(&c.id)) {
                        return Err(Error::conflict(
                            "one or more charges have already been invoiced",
                        ));
                    }
                    let Some(first) = selected.first() else {
                        return Err(Error::validation(
                            "no matching charges found for invoice finalization",
                        ));
                    };
                    let currency = first.amount.currency.clone();
                    let mut total = Money::zero(currency.clone());
                    for c in &selected {
                        total = total.try_add(c.amount.clone())?;
                    }
                    let mut invoice = Invoice::new(account_id, currency);
                    invoice.charge_ids = selected.iter().map(|c| c.id).collect();
                    invoice.total = total;
                    invoice.finalize()?;
                    let i = BillingRepository::create_invoice(txn, &invoice).await?;
                    AuditLogRepository::log(
                        txn,
                        "invoice",
                        i.id,
                        "finalize",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&i)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "InvoiceFinalized",
                        &serde_json::json!({ "invoice_id": i.id }),
                    )
                    .await?;
                    Ok(i)
                })
            })
            .await?;
        Ok(res)
    }

    pub async fn post_payment(
        &self,
        invoice_id: Uuid,
        amount: Money,
        method: PaymentMethod,
        reference: Option<String>,
        ctx: &UserContext,
    ) -> Result<Payment> {
        if amount.amount <= rust_decimal::Decimal::ZERO {
            return Err(Error::validation("payment amount must be positive"));
        }
        let mut payment = Payment::new(invoice_id, amount, method);
        payment.reference = reference;
        let ctx_clone = ctx.clone();
        let payment_clone = payment.clone();
        let res = self
            .db
            .in_txn::<_, Payment>(|txn| {
                Box::pin(async move {
                    let invoice = BillingRepository::select_invoice_for_update(txn, invoice_id)
                        .await?
                        .ok_or_else(|| Error::not_found(format!("invoice {invoice_id}")))?;
                    if !matches!(
                        invoice.status,
                        InvoiceStatus::Finalized | InvoiceStatus::PartiallyPaid
                    ) {
                        return Err(Error::conflict(format!(
                            "cannot post payment to invoice in status {:?}",
                            invoice.status
                        )));
                    }
                    if payment_clone.amount.currency != invoice.total.currency {
                        return Err(Error::validation(format!(
                            "payment currency {} does not match invoice currency {}",
                            payment_clone.amount.currency.0.as_str(),
                            invoice.total.currency.0.as_str()
                        )));
                    }
                    let p = BillingRepository::create_payment(txn, &payment_clone).await?;
                    let payments =
                        BillingRepository::list_payments_for_invoice(txn, invoice_id).await?;
                    let mut paid = Money::zero(invoice.total.currency.clone());
                    for pmt in &payments {
                        paid = paid.try_add(pmt.amount.clone())?;
                    }
                    let mut next = invoice.clone();
                    next.status = if paid.amount >= invoice.total.amount {
                        InvoiceStatus::Paid
                    } else {
                        InvoiceStatus::PartiallyPaid
                    };
                    next.updated_at = jiff::Timestamp::now();
                    BillingRepository::update_invoice(txn, &next).await?;
                    AuditLogRepository::log(
                        txn,
                        "payment",
                        p.id,
                        "post",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(&p)),
                        &ctx_clone,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "PaymentPosted",
                        &serde_json::json!({ "payment_id": p.id, "invoice_id": invoice_id }),
                    )
                    .await?;
                    Ok(p)
                })
            })
            .await?;
        Ok(res)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_money_sum_smoke() {
        let usd = Iso4217::new("USD").unwrap();
        let a = Money::new(rust_decimal::Decimal::new(100, 2), usd.clone());
        let b = Money::new(rust_decimal::Decimal::new(200, 2), usd);
        let s = a.try_add(b).unwrap();
        assert_eq!(s.amount, rust_decimal::Decimal::new(300, 2));
    }
}
