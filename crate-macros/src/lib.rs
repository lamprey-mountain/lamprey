use proc_macro::TokenStream;

mod diff;
mod endpoint;
mod handler;
mod handlers_new;
mod ids;
mod record;

#[proc_macro_derive(Diff, attributes(diff))]
pub fn derive_diff(input: TokenStream) -> TokenStream {
    diff::expand_diff_derive(input)
}

// FIXME(doc): "no item named `Serialize` in scope"
/// derive common traits for a type
///
/// ## syntax
///
/// - `#[record]` basic record type
/// - `#[record(params)]` to derive [`IntoParams`] if feature `utoipa` is enabled
///
/// ## common traits
///
/// these are derived for all types
///
/// - [`Debug`]
/// - [`Clone`]
/// - [`Serialize`] if feature `serde` is enabled
/// - [`Deserialize`] if feature `serde` is enabled
/// - [`ToSchema`] if feature `utoipa` is enabled
/// - [`Validate`] if feature `validator` is enabled
#[proc_macro_attribute]
pub fn record(args: TokenStream, input: TokenStream) -> TokenStream {
    record::expand(args.into(), input.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

#[proc_macro_attribute]
pub fn handler(args: TokenStream, item: TokenStream) -> TokenStream {
    handler::expand(args.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

#[proc_macro_attribute]
pub fn endpoint(args: TokenStream, item: TokenStream) -> TokenStream {
    endpoint::expand(args.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

#[proc_macro_attribute]
pub fn handler_new(args: TokenStream, item: TokenStream) -> TokenStream {
    handlers_new::expand(args.into(), item.into())
        .unwrap_or_else(|e| e.to_compile_error())
        .into()
}

macro_rules! define_id_macro {
    ($name:ident, $ty:literal) => {
        #[doc = concat!("create a new ", $ty)]
        #[doc = ""]
        #[doc = concat!("example: `let id: ", $ty, " = ", stringify!($name), "!(some-uuid-here)`. note that quotes aren't used for uuids.")]
        #[proc_macro]
        pub fn $name(input: TokenStream) -> TokenStream {
            let lit = syn::parse_macro_input!(input as syn::LitStr);
            ids::expand_typed_id(lit, $ty).into()
        }
    };
}

define_id_macro!(user_id, "UserId");
define_id_macro!(room_id, "RoomId");
define_id_macro!(channel_id, "ChannelId");
define_id_macro!(message_id, "MessageId");
define_id_macro!(role_id, "RoleId");
define_id_macro!(media_id, "MediaId");
define_id_macro!(session_id, "SessionId");
define_id_macro!(audit_log_entry_id, "AuditLogEntryId");
define_id_macro!(embed_id, "EmbedId");
define_id_macro!(tag_id, "TagId");
define_id_macro!(report_id, "ReportId");
define_id_macro!(redex_id, "RedexId");
define_id_macro!(call_id, "CallId");
define_id_macro!(emoji_id, "EmojiId");
define_id_macro!(application_id, "ApplicationId");
define_id_macro!(notification_id, "NotificationId");
define_id_macro!(sfu_id, "SfuId");
define_id_macro!(automod_rule_id, "AutomodRuleId");
define_id_macro!(webhook_id, "WebhookId");
define_id_macro!(calendar_event_id, "CalendarEventId");
define_id_macro!(harvest_id, "HarvestId");
define_id_macro!(document_id, "DocumentId");
define_id_macro!(repo_id, "RepoId");
define_id_macro!(bookmark_id, "BookmarkId");
define_id_macro!(change_id, "ChangeId");
define_id_macro!(file_id, "FileId");
define_id_macro!(connection_id, "ConnectionId");
