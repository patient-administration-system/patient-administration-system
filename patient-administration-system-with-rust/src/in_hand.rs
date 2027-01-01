//! Work that must not be left half done: a message or a keyed request that has begun, which runs in a task of its own so
//! that a caller who hangs up does not end it (FND-96, FND-154). A server that is stopping waits for these (NFR-51).

use std::sync::LazyLock;
use tokio::sync::watch;

static COUNT: LazyLock<watch::Sender<usize>> = LazyLock::new(|| watch::channel(0).0);

/// One piece of work, for as long as this is held.
pub struct InHand(());

pub fn begin() -> InHand {
    COUNT.send_modify(|n| *n = n.checked_add(1).unwrap_or(usize::MAX));
    InHand(())
}

impl Drop for InHand {
    fn drop(&mut self) {
        COUNT.send_modify(|n| *n = n.checked_sub(1).unwrap_or(0));
    }
}

/// Resolves when nothing is in hand.
pub async fn finished() {
    // The sender is never dropped, so the wait cannot fail.
    let _ = COUNT.subscribe().wait_for(|n| *n == 0).await;
}

/// Resolves once `stop` says so. One whose sender has gone never will.
pub async fn told(stop: &mut watch::Receiver<bool>) {
    if stop.wait_for(|stop| *stop).await.is_err() {
        std::future::pending::<()>().await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_server_is_told_to_stop_only_by_the_word() {
        let (say, mut stop) = watch::channel(false);
        let soon = std::time::Duration::from_millis(20);
        assert!(tokio::time::timeout(soon, told(&mut stop)).await.is_err());
        say.send(true).unwrap();
        told(&mut stop).await;
        let (gone, mut stop) = watch::channel(false);
        drop(gone);
        assert!(tokio::time::timeout(soon, told(&mut stop)).await.is_err());
    }
}
