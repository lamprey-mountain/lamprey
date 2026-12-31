use super::AutomodContext;
use common::v1::types::{EmbedCreate, MessageCreate, RoomId, UserId, automod::AutomodTextLocation};

use super::{Scannable, ScannableSet, ScannableTarget};

#[test]
fn webhook_has_an_author_but_no_member_and_scans_embed_text() {
    let author = UserId::new();
    let mut ctx = AutomodContext::new(RoomId::new(), author);
    assert_eq!(ctx.member_id(), Some(author));
    ctx.is_webhook = true;
    assert_eq!(ctx.member_id(), None);
    assert_eq!(ctx.user_id, author);

    // GitHub-compatible pull request notifications are embed-only messages.
    let message = MessageCreate::default().embed(EmbedCreate {
        title: Some("Opened a pull request".into()),
        ..Default::default()
    });
    let mut set = ScannableSet::new(message.target());
    message.scan(&mut set);
    assert!(matches!(
        set.text.as_slice(),
        [("Opened a pull request", AutomodTextLocation::EmbedTitle)]
    ));
}
