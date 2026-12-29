//! Part of [`super`]: billing.

use super::*;
use crate::db::sql::Transact;
use crate::hl7v2::pid_translation::{Ft1, parse_ft1_at};

#[utoipa::path(
    post,
    path = "/api/hl7/v2/dft",
    tag = "Hl7",
    summary = "Dft",
    responses(
        (status = 200, description = "The HL7 v2 ACK frame (`text/plain`); an `AE` or `AR` acknowledgement gives the reason in `MSA-3` (there is no `ERR` segment)", body = String, content_type = "text/plain"),
        (status = "4XX", description = "Client error; an RFC 9457 problem (`application/problem+json`) with a machine-readable `code`"),
        (status = "5XX", description = "Server or upstream error; an RFC 9457 problem (`application/problem+json`)"),
    )
)]
pub async fn dft(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: String,
) -> impl IntoResponse {
    let r = match person_request(&state, &headers, &body) {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let (parsed, currency) = match parse_charges(&r) {
        Ok(p) => p,
        Err(ack) => return ack,
    };
    let (person_id, _) = match dedup_or_create_person(r.client.as_ref(), &r.pid, &r.upstream).await
    {
        Ok(person) => person,
        Err(e) => return ae(&r.inbound, &client_text(&e)),
    };
    let audit = r.audit;
    let count = parsed.len();
    let outcome = state
        .db
        .in_txn::<_, (uuid::Uuid, usize)>(|txn| {
            Box::pin(async move {
                use crate::db::repositories::billing::BillingRepository;
                let account = match BillingRepository::lock_open_account(txn, person_id).await? {
                    Some(a) => a,
                    None => {
                        let acct = Account::new(person_id, currency.clone());
                        let saved = BillingRepository::create_account(txn, &acct).await?;
                        AuditLogRepository::log(
                            txn,
                            "account",
                            saved.id,
                            "open_via_hl7v2_p03",
                            None,
                            Some(patient_administration_system_domain::jsonx::snapshot(
                                &saved,
                            )),
                            &audit,
                        )
                        .await?;
                        saved
                    }
                };
                let account_id = account.id;
                for CheckedCharge {
                    position,
                    ft1,
                    money,
                } in parsed
                {
                    let mut charge = Charge::new(account_id, ft1.code, ft1.description, money);
                    if let Some(at) = ft1.posted_at {
                        charge.posted_at = at;
                    }
                    crate::validation::check_account_takes(&account, &charge).map_err(
                        |e| match e {
                            patient_administration_system_domain::Error::Validation(_) => {
                                crate::Error::validation(format!(
                                    "FT1[{position}]-11.2 currency differs from the account"
                                ))
                            }
                            other => other.into(),
                        },
                    )?;
                    let saved = BillingRepository::create_charge(txn, &charge).await?;
                    AuditLogRepository::log(
                        txn,
                        "charge",
                        saved.id,
                        "post_via_hl7v2_p03",
                        None,
                        Some(patient_administration_system_domain::jsonx::snapshot(
                            &saved,
                        )),
                        &audit,
                    )
                    .await?;
                    OutboxRepository::publish(
                        txn,
                        "ChargePosted",
                        &serde_json::json!({
                            "charge_id": saved.id,
                            "account_id": account_id,
                            "person_id": person_id,
                            "source": "hl7v2_p03",
                        }),
                    )
                    .await?;
                }
                Ok((account_id, count))
            })
        })
        .await;
    match outcome {
        Ok((account_id, n)) => {
            let diag = if n == 1 {
                format!("charge posted account={account_id}")
            } else {
                format!("charges_posted={n} account={account_id}")
            };
            aa(&r.inbound, Some(&diag))
        }
        Err(e) => ae(&r.inbound, &e.client_message()),
    }
}

struct CheckedCharge {
    position: u32,
    ft1: Ft1,
    money: Money,
}

/// Validate every charge before a new PID can create a person. Only the
/// account checks depend on the open account locked in the transaction.
fn parse_charges(r: &PersonRequest) -> Result<(Vec<CheckedCharge>, Iso4217), Hl7Response> {
    let mut parsed = Vec::new();
    let mut shared = None;
    for (seg, position) in r.message.segments_named("FT1").zip(1u32..) {
        let ft1 = parse_ft1_at(seg, position).map_err(|e| ae(&r.inbound, &client_text(&e)))?;
        let refuse = |reason: &str| ae(&r.inbound, &format!("FT1[{position}]-{reason}"));
        if !matches!(ft1.transaction_type.as_str(), "CG" | "") {
            return Err(refuse("6 transaction type not supported (CG only)"));
        }
        let currency = Iso4217::new(&ft1.currency)
            .map_err(|_| refuse("11.2 currency must be three uppercase letters"))?;
        if shared.get_or_insert_with(|| currency.clone()) != &currency {
            return Err(refuse("11.2 currency differs from an earlier FT1"));
        }
        let money = Money::parse(&ft1.amount, currency)
            .map_err(|_| refuse("11.1 amount is not a number or has too many decimal places"))?;
        crate::validation::validate_charge_amount(&money)
            .map_err(|_| refuse("11.1 charge amount must be non-negative"))?;
        parsed.push(CheckedCharge {
            position,
            ft1,
            money,
        });
    }
    let currency = shared.ok_or_else(|| ae(&r.inbound, "no FT1 segments"))?;
    Ok((parsed, currency))
}
