//! Which channels a carrier says do not reach a patient, so that the next message goes another way (FND-46).

use uuid::Uuid;

use crate::Result;
use crate::db::repositories::letter::delivery_channel_from_str;
use crate::db::row::RowExt;
use crate::db::sql::{Conn, Stmt};
use crate::models::communication::DeliveryChannel;

/// `order` without the channels on which a message about this appointment bounced, and with those on which another
/// message to this patient bounced moved to the end. A bounce counts until a person has dealt with the contact details,
/// or a later message on that channel is reported delivered.
pub async fn order_after_bounces<C: Conn>(
    conn: &C,
    order: Vec<DeliveryChannel>,
    person_id: Uuid,
    appointment_id: Uuid,
) -> Result<Vec<DeliveryChannel>> {
    let rows = conn
        .all(Stmt::new(
            "SELECT g.channel, COALESCE(bool_or(g.appointment_id = $2 AND g.created_at >= COALESCE(a.moved_at, '-infinity'::timestamptz)), false) AS about_this \
             FROM generated_letters g JOIN message_receipts r ON r.letter_id = g.id AND r.event = 'bounced' \
               LEFT JOIN appointments a ON a.id = g.appointment_id \
             WHERE g.person_id = $1 \
               AND NOT EXISTS (SELECT 1 FROM contact_problem_resolutions c \
                                WHERE c.person_id = g.person_id AND c.resolved_at >= r.occurred_at) \
               AND NOT EXISTS (SELECT 1 FROM generated_letters l JOIN message_receipts d ON d.letter_id = l.id \
                                WHERE l.person_id = g.person_id AND l.channel = g.channel \
                                  AND d.event = 'delivered' AND d.occurred_at > r.occurred_at) \
             GROUP BY g.channel",
            [person_id.into(), appointment_id.into()],
        ))
        .await?;
    let mut bounced = Vec::with_capacity(rows.len());
    for r in &rows {
        bounced.push((
            delivery_channel_from_str(&r.col::<String>("channel")?)?,
            r.col::<bool>("about_this")?,
        ));
    }
    Ok(reorder(order, &bounced))
}

fn reorder(
    mut order: Vec<DeliveryChannel>,
    bounced: &[(DeliveryChannel, bool)],
) -> Vec<DeliveryChannel> {
    order.retain(|c| !bounced.contains(&(*c, true)));
    // A stable sort: the rest keep their order.
    order.sort_by_key(|c| bounced.contains(&(*c, false)));
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    use DeliveryChannel::*;

    #[test]
    fn a_channel_that_bounced_is_left_out_for_this_appointment_and_last_for_another() {
        let order = vec![Sms, WhatsApp, Email];
        assert_eq!(reorder(order.clone(), &[]), order);
        assert_eq!(reorder(order.clone(), &[(Sms, true)]), [WhatsApp, Email]);
        assert_eq!(
            reorder(order.clone(), &[(Sms, false)]),
            [WhatsApp, Email, Sms]
        );
        assert_eq!(
            reorder(order, &[(Sms, true), (WhatsApp, false)]),
            [Email, WhatsApp]
        );
    }
}
