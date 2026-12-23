//! Part of [`super`]: billing.

use super::*;
use crate::db::sql::Transact;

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
    let r = match resolve_person_or_ack(&state, &headers, &body).await {
        Ok(r) => r,
        Err(ack_resp) => return ack_resp,
    };
    let (parsed, currency) = match parse_charges(&r) {
        Ok(p) => p,
        Err(ack) => return ack,
    };
    let person_id = r.person_id;
    let audit_clone = r.audit.clone();
    let parsed_clone = parsed.clone();
    let count = parsed.len();
    let outcome = state
        .db
        .in_txn::<_, (uuid::Uuid, usize)>(|txn| {
            Box::pin(async move {
                use crate::db::repositories::billing::BillingRepository;
                let account =
                    match BillingRepository::find_open_account_for_patient(txn, person_id).await? {
                        Some(a) => BillingRepository::lock_account(txn, a.id).await?,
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
                                &audit_clone,
                            )
                            .await?;
                            saved
                        }
                    };
                let account_id = account.id;
                for ft1 in &parsed_clone {
                    let amount = ft1.amount.parse::<rust_decimal::Decimal>().map_err(|_| {
                        crate::Error::validation(format!(
                            "FT1[{}]-11.1 amount is not a number",
                            ft1.label()
                        ))
                    })?;
                    let money = Money::new(amount, currency.clone());
                    let mut charge =
                        Charge::new(account_id, ft1.code.clone(), ft1.description.clone(), money);
                    if let Some(at) = ft1.posted_at {
                        charge.posted_at = at;
                    }
                    crate::validation::validate_charge(&charge)?;
                    crate::billing::check_account_takes(&account, &charge)?;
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
                        &audit_clone,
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

/// The FT1 charges of a DFT^P03 message, all in one currency, or the ACK to send back when they are not.
fn parse_charges(
    r: &ResolvedHeader,
) -> std::result::Result<(Vec<crate::hl7v2::pid_translation::Ft1>, Iso4217), Hl7Response> {
    let ft1_segs: Vec<_> = r.message.segments_named("FT1").collect();
    if ft1_segs.is_empty() {
        return Err(ae(&r.inbound, "no FT1 segments"));
    }
    let mut parsed: Vec<crate::hl7v2::pid_translation::Ft1> = Vec::with_capacity(ft1_segs.len());
    let mut shared_currency: Option<String> = None;
    for seg in &ft1_segs {
        let ft1 = match parse_ft1(seg) {
            Ok(f) => f,
            Err(e) => return Err(ae(&r.inbound, &client_text(&e))),
        };
        if !matches!(ft1.transaction_type.as_str(), "CG" | "") {
            return Err(ae(
                &r.inbound,
                &format!(
                    "FT1[{}]-6 transaction type not supported (CG only)",
                    ft1.label()
                ),
            ));
        }
        match &shared_currency {
            None => shared_currency = Some(ft1.currency.clone()),
            Some(c) if c == &ft1.currency => {}
            Some(_) => {
                return Err(ae(
                    &r.inbound,
                    &format!(
                        "FT1[{}]-11.2 currency differs from an earlier FT1",
                        ft1.label()
                    ),
                ));
            }
        }
        parsed.push(ft1);
    }
    let Some(currency_code) = shared_currency else {
        return Err(ae(&r.inbound, "no FT1 segments"));
    };
    let currency = match Iso4217::new(&currency_code) {
        Ok(c) => c,
        Err(e) => return Err(ae(&r.inbound, &client_text(&e))),
    };

    Ok((parsed, currency))
}
