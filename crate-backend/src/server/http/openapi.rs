use crate::types;
use serde_json::json;
use utoipa::{Modify, OpenApi, openapi::extensions::Extensions};

#[derive(OpenApi)]
#[openapi(
components(schemas(
    // utoipa seems to forget to add these types specifically
    types::UserIdReq,
    common::v1::types::misc::ApplicationIdReq,
    common::v1::types::PaginationQuery<common::v1::types::MessageId>,
    common::v1::types::pagination::PaginationResponse<types::Message>,
    // moderation types
    common::v1::types::moderation::ReportReason,
    common::v1::types::moderation::ReportDestination,
    // federation types
    common::v1::types::federation::ServerKey,
    // component types
    common::v1::types::components::Component<common::v1::types::components::Create>,
    common::v1::types::components::Component<common::v1::types::components::Canonical>,
    common::v1::types::components::Component<common::v1::types::components::Encrypted>,
    common::v1::types::components::ComponentType<common::v1::types::components::Create>,
    common::v1::types::components::ComponentType<common::v1::types::components::Canonical>,
    common::v1::types::components::ComponentType<common::v1::types::components::Encrypted>,
    common::v1::types::components::Components<common::v1::types::components::Create>,
    common::v1::types::components::Components<common::v1::types::components::Canonical>,
    common::v1::types::components::Components<common::v1::types::components::Encrypted>,
)),
modifiers(&BadgeModifier, &NestedTags),
info(
    title = "api doccery",
    description = include_str!("../../../docs/index.md"),
),
tags(
    (name = "sync", description = include_str!("../../../docs/sync.md")),
    (name = "auth", description = include_str!("../../../docs/auth.md")),
),
)]
pub struct ApiDoc;

pub struct BadgeModifier;

pub struct NestedTags;

impl Modify for BadgeModifier {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        for (_path, path_item) in openapi.paths.paths.iter_mut() {
            let mut ops = vec![];
            if let Some(op) = &mut path_item.head {
                ops.push(op);
            }
            if let Some(op) = &mut path_item.get {
                ops.push(op);
            }
            if let Some(op) = &mut path_item.post {
                ops.push(op);
            }
            if let Some(op) = &mut path_item.put {
                ops.push(op);
            }
            if let Some(op) = &mut path_item.patch {
                ops.push(op);
            }
            if let Some(op) = &mut path_item.delete {
                ops.push(op);
            }

            for op in ops {
                let mut badges = Vec::new();
                let mut perms = Vec::new();
                let mut optional_perms = Vec::new();
                let mut server_perms = Vec::new();
                let mut server_optional_perms = Vec::new();
                let mut scopes = Vec::new();
                let mut optional_scopes = Vec::new();
                let mut audit_log_entry_types = Vec::new();

                if let Some(tags) = &mut op.tags {
                    tags.retain(|tag| {
                        if tag == "badge.admin_only" {
                            badges.push("server admins".to_string());
                            false
                        } else if tag == "badge.sudo" {
                            badges.push("requires sudo".to_string());
                            false
                        } else if tag == "badge.room-mfa" {
                            badges.push("requires mfa".to_string());
                            false
                        } else if tag == "badge.room-mfa-opt" {
                            badges.push("optional mfa".to_string());
                            false
                        } else if tag == "badge.room-sudo" {
                            badges.push("optional sudo".to_string());
                            false
                        } else if let Some(perm) = tag.strip_prefix("badge.perm.") {
                            perms.push(perm.to_string());
                            false
                        } else if tag == "badge.internal" {
                            badges.push("internal".to_string());
                            false
                        } else if tag == "badge.public" {
                            badges.push("public".to_string());
                            false
                        } else if tag == "badge.unauthenticated" {
                            badges.push("unauthenticated".to_string());
                            false
                        } else if let Some(perm) = tag.strip_prefix("badge.perm-opt.") {
                            optional_perms.push(perm.to_string());
                            false
                        } else if let Some(server_perm_req) = tag.strip_prefix("badge.server-perm.")
                        {
                            server_perms.push(server_perm_req.to_string());
                            false
                        } else if let Some(server_perm_opt) =
                            tag.strip_prefix("badge.server-perm-opt.")
                        {
                            server_optional_perms.push(server_perm_opt.to_string());
                            false
                        } else if let Some(scope) = tag.strip_prefix("badge.scope.") {
                            scopes.push(scope.to_string());
                            false
                        } else if let Some(scope) = tag.strip_prefix("badge.scope-opt.") {
                            optional_scopes.push(scope.to_string());
                            false
                        } else if let Some(audit_log_type) = tag.strip_prefix("badge.audit-log.") {
                            audit_log_entry_types.push(audit_log_type.to_string());
                            false
                        } else {
                            true
                        }
                    });
                }

                let x_badges = op
                    .extensions
                    .get_or_insert_with(|| {
                        utoipa::openapi::extensions::Extensions::builder().build()
                    })
                    .entry("x-badges".to_string())
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                    .unwrap();

                for badge in badges {
                    x_badges.push(json!({
                        "name": badge,
                        "position": "before",
                    }));
                }

                let mut requirements_formatted = vec![];

                for perm in perms {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-permission-required">{perm}</div>"#
                    ));
                }

                for perm in optional_perms {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-permission-optional">{perm}</div>"#
                    ));
                }

                for server_perm in server_perms {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-server-permission-required">server:{server_perm}</div>"#
                    ));
                }

                for server_perm in server_optional_perms {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-server-permission-optional">server:{server_perm}</div>"#
                    ));
                }

                for scope in scopes {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-scope-required">{scope}</div>"#
                    ));
                }

                for scope in optional_scopes {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-scope-optional">{scope}</div>"#
                    ));
                }

                for audit_log_type in audit_log_entry_types {
                    requirements_formatted.push(format!(
                        r#"<div class="markdown-alert-audit-log">creates audit log entry of type: {audit_log_type}</div>"#
                    ));
                }

                let desc = op.description.get_or_insert_default();
                *desc = format!("{}\n\n{desc}", requirements_formatted.join("\n"));
            }
        }
    }
}

impl Modify for NestedTags {
    fn modify(&self, openapi: &mut utoipa::openapi::OpenApi) {
        let tag_groups = json!([
            {
                "name": "auth",
                "description": "authentication and session management",
                "tags": ["session", "auth"],
            },
            {
                "name": "room",
                "description": "working with rooms",
                "tags": ["room", "room_member", "room_template", "room_analytics", "role", "emoji", "automod"],
            },
            {
                "name": "channel",
                "description": "working with channels",
                "tags": ["channel", "thread", "tag", "message", "reaction", "voice", "calendar", "document", "repo", "flume", "redex"],
            },
            {
                "name": "user",
                "description": "working with users",
                "tags": ["user", "user_email", "preferences", "relationship", "dm", "inbox", "push"],
            },
            {
                "name": "integrations",
                "description": "working with third party services",
                "tags": ["application", "oauth", "webhook", "user_connection"],
            },
            {
                "name": "other",
                "description": "the rest of the routes",
                "tags": ["debug", "invite", "media", "moderation", "sync", "search", "public", "admin", "ack", "e2ee", "federation", "server"],
            },
        ]);

        if let Some(tags) = &mut openapi.tags {
            for tag in tags {
                tag.extensions
                    .get_or_insert_with(|| {
                        utoipa::openapi::extensions::Extensions::builder().build()
                    })
                    .insert(
                        "x-displayName".to_string(),
                        tag.name.replace("_", " ").into(),
                    );
            }
        }

        openapi
            .extensions
            .get_or_insert_default()
            .merge(Extensions::builder().add("x-tagGroups", tag_groups).build());
    }
}
