//! RTT cockpit controller — one page at `/rtt`.

use crate::tpl::json;
use crate::views::Views;
use axa::prelude::*;
use axum::Extension;

use crate::models::rtt::{count_active_pathways, list_active_pathways};

pub fn routes() -> Routes {
    Routes::new().prefix("/rtt").add("/", get(index))
}

/// `GET /rtt` — the 500 non-stopped RTT pathways that started first, with computed weeks-waiting,
/// sorted worst-breach-first. When there are more, the page says so, and that its breach count covers only these.
pub async fn index(
    Extension(v): Extension<Views>,
    State(ctx): State<AppContext>,
) -> Result<Response> {
    let pathways = list_active_pathways(&ctx.db).await.map_err(Error::wrap)?;
    let total = count_active_pathways(&ctx.db).await.map_err(Error::wrap)?;
    let breach_count = pathways.iter().filter(|p| p.is_breaching).count();
    v.render(
        "rtt/index.html",
        json!({
            "version": env!("CARGO_PKG_VERSION"),
            "pathways": pathways,
            "total_pathways": total,
            "cut_short": usize::try_from(total).is_ok_and(|n| n > pathways.len()),
            "breach_count": breach_count,
        }),
    )
}
