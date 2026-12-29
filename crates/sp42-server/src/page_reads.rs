//! Pin one revision before extracting the blocks used by review and verification.

use sp42_core::{ActionError, ParsoidBlock, WikiConfig, WikitextPageRef};

use crate::action_routes::action_error_from_editor;
use crate::runtime_adapters::BearerHttpClient;
use crate::state::{AppState, SessionSnapshot};
use crate::wiki_reads::fetch_latest_revid;

/// An explicit revision wins over an oldid URL. A zero value requests the latest revision.
pub(crate) fn page_target(input: &str, rev_id: u64) -> WikitextPageRef {
    let target = sp42_core::parse_page_target(input);
    WikitextPageRef {
        title: target.title,
        rev_id: if rev_id == 0 { target.rev_id } else { rev_id },
    }
}

pub(crate) async fn read_page(
    state: &AppState,
    session: &SessionSnapshot,
    config: &WikiConfig,
    mut page: WikitextPageRef,
) -> Result<(WikitextPageRef, Vec<ParsoidBlock>), ActionError> {
    if page.rev_id == 0 {
        // Only the configured wiki API receives the session's bearer.
        let client = BearerHttpClient::new(state.http_client.clone(), session.access_token.clone())
            .on_denial(crate::session_runtime::revoke_grant(
                &session.capability_cache,
                &config.wiki_id,
            ));
        page.rev_id = fetch_latest_revid(&client, config, &page.title).await?;
    }
    let blocks = state
        .wikitext_editor
        .extract_blocks(config, &page)
        .await
        .map_err(|error| action_error_from_editor(&error))?;
    Ok((page, blocks))
}
