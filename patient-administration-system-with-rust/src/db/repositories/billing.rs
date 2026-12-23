//! billing repository — Account, Charge, Invoice, Payment

use crate::db::sql::{Conn, Stmt, Table};
use std::str::FromStr;

use rust_decimal::Decimal;
use uuid::Uuid;

use crate::db::entities::{account, charge, invoice, payment};
use crate::models::billing::{
    Account, AccountStatus, Charge, Invoice, InvoiceStatus, Payment, PaymentMethod,
};
use crate::models::{Iso4217, Money};
use crate::{Error, Result};

pub struct BillingRepository;

impl BillingRepository {
    pub async fn create_account<C: Conn>(conn: &C, a: &Account) -> Result<Account> {
        let am = account_to_row(a);
        am.insert(conn).await?;
        Ok(a.clone())
    }

    /// The account, with its row locked until the transaction ends: charges, invoices and closing take turns.
    pub async fn lock_account<C: Conn>(conn: &C, id: Uuid) -> Result<Account> {
        conn.one_as::<account::Model>(Stmt::new(
            "SELECT * FROM accounts WHERE id = $1 FOR UPDATE",
            [id.into()],
        ))
        .await?
        .map(account_from_model)
        .transpose()?
        .ok_or_else(|| Error::not_found(format!("account {id}")))
    }

    pub async fn find_open_account_for_patient<C: Conn>(
        conn: &C,
        person_id: Uuid,
    ) -> Result<Option<Account>> {
        let m = conn
            .one_as::<account::Model>(Stmt::new(
                "SELECT * FROM accounts WHERE person_id = $1 AND status = $2 LIMIT 1",
                [
                    person_id.into(),
                    account_status_to_str(AccountStatus::Open).into(),
                ],
            ))
            .await?;
        m.map(account_from_model).transpose()
    }

    /// The patient's open account, locked, or none. Whoever finds none and opens one runs alone until the transaction ends,
    /// so two requests at once open one account (FND-107). This is a lock and not a unique index because merging two
    /// patients can leave two open accounts, which a person then settles.
    pub async fn lock_open_account<C: Conn>(conn: &C, person_id: Uuid) -> Result<Option<Account>> {
        conn.run(Stmt::new(
            "SELECT pg_advisory_xact_lock(hashtextextended($1, 0))",
            [format!("account:{person_id}").into()],
        ))
        .await?;
        match Self::find_open_account_for_patient(conn, person_id).await? {
            Some(a) => {
                let a = Self::lock_account(conn, a.id).await?;
                Ok((a.status == AccountStatus::Open).then_some(a))
            }
            None => Ok(None),
        }
    }

    /// Close an account. The row is locked and an account already closed is refused with `409`, so a repeat
    /// cannot move `closed_at` or publish a second `AccountClosed` event (OFH-11).
    pub async fn close_account<C: Conn>(conn: &C, id: Uuid) -> Result<Account> {
        let m = conn
            .one_as::<account::Model>(Stmt::new(
                "SELECT * FROM accounts WHERE id = $1 LIMIT 1 FOR UPDATE",
                [id.into()],
            ))
            .await?
            .ok_or_else(|| Error::not_found(format!("account {id}")))?;
        if m.status == account_status_to_str(AccountStatus::Closed) {
            return Err(Error::conflict("that account is already closed"));
        }
        let now = jiff::Timestamp::now();
        let mut am = m.patch();
        am.set(
            "status",
            account_status_to_str(AccountStatus::Closed).to_string(),
        );
        am.set("closed_at", Some(now));
        am.set("updated_at", now);
        let updated = am.update(conn).await?;
        account_from_model(updated)
    }

    pub async fn create_charge<C: Conn>(conn: &C, c: &Charge) -> Result<Charge> {
        let am = charge_to_row(c);
        am.insert(conn).await?;
        Ok(c.clone())
    }

    /// Locate a charge by its primary id. Used by the v0.19 HL7 v2
    /// outbound publisher (`ChargePosted → DFT^P03`) to chain
    /// charge → account → patient when the outbox payload only
    /// carries `charge_id`.
    pub async fn find_charge_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Charge>> {
        let m = conn
            .one_as::<charge::Model>(Stmt::new(
                "SELECT * FROM charges WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(charge_from_model).transpose()
    }

    /// Locate an account by its primary id. Companion to
    /// `find_charge_by_id`.
    pub async fn find_account_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Account>> {
        let m = conn
            .one_as::<account::Model>(Stmt::new(
                "SELECT * FROM accounts WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(account_from_model).transpose()
    }

    pub async fn list_charges_for_account<C: Conn>(
        conn: &C,
        account_id: Uuid,
    ) -> Result<Vec<Charge>> {
        let rows = conn
            .all_as::<charge::Model>(Stmt::new(
                "SELECT * FROM charges WHERE account_id = $1",
                [account_id.into()],
            ))
            .await?;
        rows.into_iter().map(charge_from_model).collect()
    }

    pub async fn create_invoice<C: Conn>(conn: &C, i: &Invoice) -> Result<Invoice> {
        let am = invoice_to_row(i)?;
        am.insert(conn).await?;
        Ok(i.clone())
    }

    pub async fn find_invoice_by_id<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Invoice>> {
        let m = conn
            .one_as::<invoice::Model>(Stmt::new(
                "SELECT * FROM invoices WHERE id = $1 LIMIT 1",
                [id.into()],
            ))
            .await?;
        m.map(invoice_from_model).transpose()
    }

    pub async fn select_invoice_for_update<C: Conn>(conn: &C, id: Uuid) -> Result<Option<Invoice>> {
        let m = conn
            .one_as::<invoice::Model>(Stmt::new(
                "SELECT * FROM invoices WHERE id = $1 LIMIT 1 FOR UPDATE",
                [id.into()],
            ))
            .await?;
        m.map(invoice_from_model).transpose()
    }

    pub async fn list_invoices_for_account<C: Conn>(
        conn: &C,
        account_id: Uuid,
    ) -> Result<Vec<Invoice>> {
        let rows = conn
            .all_as::<invoice::Model>(Stmt::new(
                "SELECT * FROM invoices WHERE account_id = $1",
                [account_id.into()],
            ))
            .await?;
        rows.into_iter().map(invoice_from_model).collect()
    }

    pub async fn update_invoice<C: Conn>(conn: &C, i: &Invoice) -> Result<Invoice> {
        invoice_to_row(i)?.update_row(conn).await?;
        Ok(i.clone())
    }

    pub async fn create_payment<C: Conn>(conn: &C, p: &Payment) -> Result<Payment> {
        let am = payment_to_row(p);
        am.insert(conn).await?;
        Ok(p.clone())
    }

    pub async fn list_payments_for_invoice<C: Conn>(
        conn: &C,
        invoice_id: Uuid,
    ) -> Result<Vec<Payment>> {
        let rows = conn
            .all_as::<payment::Model>(Stmt::new(
                "SELECT * FROM payments WHERE invoice_id = $1",
                [invoice_id.into()],
            ))
            .await?;
        rows.into_iter().map(payment_from_model).collect()
    }
}

// --- enum conversions ---

pub(crate) fn account_status_to_str(s: AccountStatus) -> &'static str {
    match s {
        AccountStatus::Open => "open",
        AccountStatus::Closed => "closed",
    }
}

pub(crate) fn account_status_from_str(s: &str) -> Result<AccountStatus> {
    match s {
        "open" => Ok(AccountStatus::Open),
        "closed" => Ok(AccountStatus::Closed),
        other => Err(Error::internal(format!("unknown account status: {other}"))),
    }
}

pub(crate) fn invoice_status_to_str(s: InvoiceStatus) -> &'static str {
    match s {
        InvoiceStatus::Draft => "draft",
        InvoiceStatus::Finalized => "finalized",
        InvoiceStatus::Paid => "paid",
        InvoiceStatus::PartiallyPaid => "partially_paid",
        InvoiceStatus::Void => "void",
    }
}

pub(crate) fn invoice_status_from_str(s: &str) -> Result<InvoiceStatus> {
    match s {
        "draft" => Ok(InvoiceStatus::Draft),
        "finalized" => Ok(InvoiceStatus::Finalized),
        "paid" => Ok(InvoiceStatus::Paid),
        "partially_paid" => Ok(InvoiceStatus::PartiallyPaid),
        "void" => Ok(InvoiceStatus::Void),
        other => Err(Error::internal(format!("unknown invoice status: {other}"))),
    }
}

pub(crate) fn payment_method_to_str(m: PaymentMethod) -> &'static str {
    match m {
        PaymentMethod::Cash => "cash",
        PaymentMethod::Card => "card",
        PaymentMethod::BankTransfer => "bank_transfer",
        PaymentMethod::Insurance => "insurance",
        PaymentMethod::Other => "other",
    }
}

pub(crate) fn payment_method_from_str(s: &str) -> Result<PaymentMethod> {
    match s {
        "cash" => Ok(PaymentMethod::Cash),
        "card" => Ok(PaymentMethod::Card),
        "bank_transfer" => Ok(PaymentMethod::BankTransfer),
        "insurance" => Ok(PaymentMethod::Insurance),
        "other" => Ok(PaymentMethod::Other),
        other => Err(Error::internal(format!("unknown payment method: {other}"))),
    }
}

// --- struct conversions ---

fn account_to_row(a: &Account) -> account::Model {
    account::Model {
        id: a.id,
        person_id: a.person_id,
        status: account_status_to_str(a.status).to_string(),
        currency: a.currency.0.clone(),
        opened_at: a.opened_at,
        closed_at: a.closed_at,
        created_at: a.created_at,
        updated_at: a.updated_at,
    }
}

fn account_from_model(m: account::Model) -> Result<Account> {
    Ok(Account {
        id: m.id,
        person_id: m.person_id,
        status: account_status_from_str(&m.status)?,
        currency: Iso4217::new(&m.currency)?,
        opened_at: m.opened_at,
        closed_at: m.closed_at,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

fn charge_to_row(c: &Charge) -> charge::Model {
    charge::Model {
        id: c.id,
        account_id: c.account_id,
        encounter_id: c.encounter_id,
        appointment_id: c.appointment_id,
        code: c.code.clone(),
        description: c.description.clone(),
        amount_value: c.amount.amount.to_string(),
        amount_currency: c.amount.currency.0.clone(),
        posted_at: c.posted_at,
        created_at: c.created_at,
    }
}

fn charge_from_model(m: charge::Model) -> Result<Charge> {
    let amount_decimal = Decimal::from_str(&m.amount_value)
        .map_err(|e| Error::internal(format!("parse charge amount: {e}")))?;
    let currency = Iso4217::new(&m.amount_currency)?;
    Ok(Charge {
        id: m.id,
        account_id: m.account_id,
        encounter_id: m.encounter_id,
        appointment_id: m.appointment_id,
        code: m.code,
        description: m.description,
        amount: Money::new(amount_decimal, currency),
        posted_at: m.posted_at,
        created_at: m.created_at,
    })
}

fn invoice_to_row(i: &Invoice) -> Result<invoice::Model> {
    let charge_ids = serde_json::to_value(&i.charge_ids)
        .map_err(|e| Error::internal(format!("serialize charge_ids: {e}")))?;
    Ok(invoice::Model {
        id: i.id,
        account_id: i.account_id,
        status: invoice_status_to_str(i.status).to_string(),
        total_value: i.total.amount.to_string(),
        total_currency: i.total.currency.0.clone(),
        charge_ids,
        finalized_at: i.finalized_at,
        created_at: i.created_at,
        updated_at: i.updated_at,
    })
}

fn invoice_from_model(m: invoice::Model) -> Result<Invoice> {
    let amount_decimal = Decimal::from_str(&m.total_value)
        .map_err(|e| Error::internal(format!("parse invoice total: {e}")))?;
    let currency = Iso4217::new(&m.total_currency)?;
    let charge_ids: Vec<Uuid> = serde_json::from_value(m.charge_ids)
        .map_err(|e| Error::internal(format!("deserialize charge_ids: {e}")))?;
    Ok(Invoice {
        id: m.id,
        account_id: m.account_id,
        status: invoice_status_from_str(&m.status)?,
        total: Money::new(amount_decimal, currency),
        charge_ids,
        finalized_at: m.finalized_at,
        created_at: m.created_at,
        updated_at: m.updated_at,
    })
}

fn payment_to_row(p: &Payment) -> payment::Model {
    payment::Model {
        id: p.id,
        invoice_id: p.invoice_id,
        amount_value: p.amount.amount.to_string(),
        amount_currency: p.amount.currency.0.clone(),
        method: payment_method_to_str(p.method).to_string(),
        reference: p.reference.clone(),
        posted_at: p.posted_at,
        created_at: p.created_at,
    }
}

fn payment_from_model(m: payment::Model) -> Result<Payment> {
    let amount_decimal = Decimal::from_str(&m.amount_value)
        .map_err(|e| Error::internal(format!("parse payment amount: {e}")))?;
    let currency = Iso4217::new(&m.amount_currency)?;
    Ok(Payment {
        id: m.id,
        invoice_id: m.invoice_id,
        amount: Money::new(amount_decimal, currency),
        method: payment_method_from_str(&m.method)?,
        reference: m.reference,
        posted_at: m.posted_at,
        created_at: m.created_at,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_decimal::Decimal;

    fn usd() -> Iso4217 {
        Iso4217::new("USD").unwrap()
    }

    #[test]
    fn test_invoice_roundtrip_via_row() {
        let mut inv = Invoice::new(Uuid::new_v4(), usd());
        inv.total = Money::new(Decimal::new(12345, 2), usd());
        inv.charge_ids = vec![Uuid::new_v4(), Uuid::new_v4()];
        let am = invoice_to_row(&inv).expect("to_row");
        let m = invoice::Model {
            id: am.id,
            account_id: am.account_id,
            status: am.status.clone(),
            total_value: am.total_value.clone(),
            total_currency: am.total_currency.clone(),
            charge_ids: am.charge_ids.clone(),
            finalized_at: am.finalized_at,
            created_at: am.created_at,
            updated_at: am.updated_at,
        };
        let back = invoice_from_model(m).expect("from_model");
        assert_eq!(back.id, inv.id);
        assert_eq!(back.status, InvoiceStatus::Draft);
        assert_eq!(back.total.amount, inv.total.amount);
        assert_eq!(back.total.currency, usd());
        assert_eq!(back.charge_ids.len(), 2);
    }
}

#[cfg(test)]
mod conversion_tests {
    use super::*;

    #[test]
    fn every_status_and_method_round_trips_through_its_text_and_an_unknown_text_is_an_error() {
        for s in [AccountStatus::Open, AccountStatus::Closed] {
            assert_eq!(
                account_status_from_str(account_status_to_str(s)).unwrap(),
                s
            );
        }
        for s in [
            InvoiceStatus::Draft,
            InvoiceStatus::Finalized,
            InvoiceStatus::Paid,
            InvoiceStatus::PartiallyPaid,
            InvoiceStatus::Void,
        ] {
            assert_eq!(
                invoice_status_from_str(invoice_status_to_str(s)).unwrap(),
                s
            );
        }
        for m in [
            PaymentMethod::Cash,
            PaymentMethod::Card,
            PaymentMethod::BankTransfer,
            PaymentMethod::Insurance,
            PaymentMethod::Other,
        ] {
            assert_eq!(
                payment_method_from_str(payment_method_to_str(m)).unwrap(),
                m
            );
        }
        assert!(account_status_from_str("frozen").is_err());
        assert!(invoice_status_from_str("lost").is_err());
        assert!(payment_method_from_str("barter").is_err());

        let now = jiff::Timestamp::now();
        let bad_charge = charge::Model {
            id: Uuid::new_v4(),
            account_id: Uuid::new_v4(),
            encounter_id: None,
            appointment_id: None,
            code: "C1".into(),
            description: "x".into(),
            amount_value: "not-a-decimal".into(),
            amount_currency: "GBP".into(),
            posted_at: now,
            created_at: now,
        };
        assert!(charge_from_model(bad_charge).is_err());

        let bad_inv = invoice::Model {
            id: Uuid::new_v4(),
            account_id: Uuid::new_v4(),
            status: "draft".into(),
            total_value: "not-a-decimal".into(),
            total_currency: "GBP".into(),
            charge_ids: serde_json::json!([]),
            finalized_at: None,
            created_at: now,
            updated_at: now,
        };
        assert!(invoice_from_model(bad_inv.clone()).is_err());
        let mut bad_ids = bad_inv;
        bad_ids.total_value = "10.00".into();
        bad_ids.charge_ids = serde_json::json!("not-an-array");
        assert!(invoice_from_model(bad_ids).is_err());
    }
}
