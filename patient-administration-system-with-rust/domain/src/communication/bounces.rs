//! Which way a message goes after others bounced (FND-46).

use crate::models::communication::DeliveryChannel;

/// `order` without the channels on which a message about this appointment bounced (`true`), and with those on which
/// another message to the patient bounced (`false`) at the end.
pub fn reorder(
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
