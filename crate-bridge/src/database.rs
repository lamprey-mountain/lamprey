use core::fmt;

use async_trait::async_trait;
use sqlx::{SqlitePool, query};
use uuid::Uuid;

use crate::{
    bridge_old::{
        Message, MessageId, Portal, PortalDiscord, PortalId, PortalLamprey, Realm, RealmDiscord,
        RealmId, RealmLamprey, RealmMember, User,
    },
    prelude::*,
};

#[async_trait]
pub trait Database: fmt::Debug + Send + Sync {
    async fn realm_create(&self, realm: Realm) -> Result<()>;
    async fn realm_update(&self, realm: Realm) -> Result<()>;
    async fn realm_delete(&self, id: RealmId) -> Result<()>;
    /// Atomically unlink a realm and its portals. Return only committed portal ids.
    async fn realm_delete_with_portals(&self, id: RealmId) -> Result<Vec<PortalId>>;
    async fn realm_delete_by_guild(&self, discord_guild_id: discord::GuildId) -> Result<()>;
    async fn realm_list(&self) -> Result<Vec<Realm>>;

    async fn realm_member_upsert(&self, member: RealmMember) -> Result<()>;
    async fn realm_member_get(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<Option<RealmMember>>;
    async fn realm_member_delete(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<()>;

    async fn portal_create(&self, portal: Portal) -> Result<()>;
    async fn portal_update(&self, portal: Portal) -> Result<()>;
    /// update only the lamprey backfill cursor
    async fn portal_update_lamprey_last_id(
        &self,
        id: PortalId,
        last_id: lamprey::MessageId,
    ) -> Result<()>;
    /// update only the discord backfill cursor
    async fn portal_update_discord_last_id(
        &self,
        id: PortalId,
        last_id: discord::MessageId,
    ) -> Result<()>;
    async fn portal_delete(&self, id: PortalId) -> Result<()>;
    async fn portal_list(&self) -> Result<Vec<Portal>>;

    async fn portal_get_by_discord_channel(
        &self,
        discord_channel_id: String,
    ) -> Result<Option<Portal>>;
    async fn portal_get_by_lamprey_channel(
        &self,
        lamprey_channel_id: String,
    ) -> Result<Option<Portal>>;

    async fn message_create(&self, portal_id: PortalId, message: Message) -> Result<()>;
    async fn message_update(&self, portal_id: PortalId, message: Message) -> Result<()>;
    async fn message_get(&self, message_id: MessageId) -> Result<Option<Message>>;
    async fn message_delete_by_discord(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<()>;
    async fn message_delete_by_lamprey(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<()>;

    async fn message_get_by_lamprey_id(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<Option<Message>>;

    async fn message_get_by_discord_id(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<Option<Message>>;

    // TODO: rename to user_foo
    // PERF: make puppet_get_by_foo_id take &str instead of String
    async fn puppet_create(&self, puppet: User) -> Result<()>;
    async fn puppet_get_by_lamprey_id(&self, lamprey_id: String) -> Result<Option<User>>;
    async fn puppet_get_by_discord_id(&self, discord_id: String) -> Result<Option<User>>;
    async fn puppet_delete(&self, lamprey_id: String) -> Result<()>;
}

#[derive(Debug)]
pub struct SqliteDatabase {
    pool: SqlitePool,
}

impl SqliteDatabase {
    pub fn new(pool: SqlitePool) -> Self {
        Self { pool }
    }
}

#[async_trait]
impl Database for SqliteDatabase {
    async fn realm_create(&self, realm: Realm) -> Result<()> {
        let continuous = if realm.continuous { 1i64 } else { 0i64 };
        let realm_id = realm.id.to_string();
        let lamprey_room_id = realm.lamprey.map(|l| l.room_id.to_string());
        let discord_guild_id = realm.discord.map(|d| d.guild_id.to_string());
        query!(
            "INSERT INTO realm (id, continuous, lamprey_room_id, discord_guild_id) VALUES (?, ?, ?, ?)",
            realm_id,
            continuous,
            lamprey_room_id,
            discord_guild_id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn realm_update(&self, realm: Realm) -> Result<()> {
        let continuous = if realm.continuous { 1i64 } else { 0i64 };
        let realm_id = realm.id.to_string();
        let lamprey_room_id = realm.lamprey.map(|l| l.room_id.to_string());
        let discord_guild_id = realm.discord.map(|d| d.guild_id.to_string());
        query!(
            "UPDATE realm SET continuous = ?, lamprey_room_id = ?, discord_guild_id = ? WHERE id = ?",
            continuous,
            lamprey_room_id,
            discord_guild_id,
            realm_id,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn realm_delete(&self, id: RealmId) -> Result<()> {
        let id_str = id.to_string();
        query!("DELETE FROM realm WHERE id = ?", id_str)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn realm_delete_with_portals(&self, id: RealmId) -> Result<Vec<PortalId>> {
        let realm_id = id.to_string();
        let mut txn = self.pool.begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query(
            "DELETE FROM message_attachment WHERE message_id IN (SELECT id FROM message WHERE portal_id IN (SELECT id FROM portal WHERE realm_id = ?))",
        )
        .bind(&realm_id)
        .execute(&mut *txn)
        .await?;
        sqlx::query(
            "DELETE FROM reaction WHERE portal_id IN (SELECT id FROM portal WHERE realm_id = ?)",
        )
        .bind(&realm_id)
        .execute(&mut *txn)
        .await?;
        sqlx::query(
            "DELETE FROM message WHERE portal_id IN (SELECT id FROM portal WHERE realm_id = ?)",
        )
        .bind(&realm_id)
        .execute(&mut *txn)
        .await?;
        let portal_ids: Vec<String> =
            sqlx::query_scalar("DELETE FROM portal WHERE realm_id = ? RETURNING id")
                .bind(&realm_id)
                .fetch_all(&mut *txn)
                .await?;
        let deleted_portals: Vec<PortalId> = portal_ids
            .into_iter()
            .map(|id| Ok(id.parse::<Uuid>()?.into()))
            .collect::<Result<_>>()?;
        sqlx::query("DELETE FROM realm WHERE id = ?")
            .bind(&realm_id)
            .execute(&mut *txn)
            .await?;
        txn.commit().await?;

        Ok(deleted_portals)
    }

    async fn realm_delete_by_guild(&self, discord_guild_id: discord::GuildId) -> Result<()> {
        let guild_id_str = discord_guild_id.to_string();
        query!("DELETE FROM realm WHERE discord_guild_id = ?", guild_id_str)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn realm_list(&self) -> Result<Vec<Realm>> {
        let rows = query!("SELECT id, continuous, lamprey_room_id, discord_guild_id FROM realm")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| Realm {
                id: r.id.expect("realm id").parse::<Uuid>().unwrap().into(),
                continuous: r.continuous,
                lamprey: r.lamprey_room_id.map(|room_id| RealmLamprey {
                    room_id: room_id.parse().unwrap(),
                }),
                discord: r.discord_guild_id.map(|guild_id| RealmDiscord {
                    guild_id: guild_id.parse().unwrap(),
                }),
            })
            .collect())
    }

    async fn realm_member_upsert(&self, member: RealmMember) -> Result<()> {
        let realm_id_str = member.realm_id.to_string();
        let lamprey_id_str = member.user_lamprey_id.to_string();
        query!(
            "INSERT INTO realm_member (realm_id, lamprey_id, nickname) VALUES (?, ?, ?)
             ON CONFLICT (realm_id, lamprey_id) DO UPDATE SET nickname = excluded.nickname",
            realm_id_str,
            lamprey_id_str,
            member.nickname
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn realm_member_get(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<Option<RealmMember>> {
        let realm_id_str = realm_id.to_string();
        let lamprey_id_str = lamprey_id.to_string();
        let row = query!(
            "SELECT nickname FROM realm_member WHERE realm_id = ? AND lamprey_id = ?",
            realm_id_str,
            lamprey_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        Ok(row.map(|r| RealmMember {
            realm_id,
            user_lamprey_id: lamprey_id,
            nickname: r.nickname,
        }))
    }

    async fn realm_member_delete(
        &self,
        realm_id: RealmId,
        lamprey_id: lamprey::UserId,
    ) -> Result<()> {
        let realm_id_str = realm_id.to_string();
        let lamprey_id_str = lamprey_id.to_string();
        query!(
            "DELETE FROM realm_member WHERE realm_id = ? AND lamprey_id = ?",
            realm_id_str,
            lamprey_id_str
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn portal_create(&self, portal: Portal) -> Result<()> {
        let lamprey = portal.lamprey.as_ref();
        let discord = portal.discord.as_ref();

        let portal_id = portal.id.to_string();
        let realm_id_str = portal.realm_id.map(|id| id.to_string());
        let lamprey_channel_id = lamprey.map(|l| l.channel_id.to_string());
        let lamprey_room_id = lamprey.map(|l| l.room_id.to_string());
        let lamprey_last_id = lamprey.map(|l| l.last_id.to_string());
        let discord_guild_id = discord.map(|d| d.guild_id.to_string());
        let discord_parent_id = discord.and_then(|d| d.parent_id.as_ref().map(|id| id.to_string()));
        let discord_channel_id = discord.map(|d| d.channel_id.to_string());
        let discord_webhook_url = discord.map(|d| d.webhook_url.to_string());
        let discord_last_id = discord.map(|d| d.last_id.to_string());

        let discord_webhook_id =
            discord.and_then(|d| d.webhook_id.as_ref().map(|id| id.to_string()));

        query!(
            "INSERT INTO portal (id, realm_id, lamprey_channel_id, lamprey_room_id, lamprey_last_id, discord_guild_id, discord_parent_id, discord_channel_id, discord_webhook_url, discord_webhook_id, discord_last_id) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            portal_id,
            realm_id_str,
            lamprey_channel_id,
            lamprey_room_id,
            lamprey_last_id,
            discord_guild_id,
            discord_parent_id,
            discord_channel_id,
            discord_webhook_url,
            discord_webhook_id,
            discord_last_id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn portal_update(&self, portal: Portal) -> Result<()> {
        let lamprey = portal.lamprey.as_ref();
        let discord = portal.discord.as_ref();

        let portal_id = portal.id.to_string();
        let realm_id_str = portal.realm_id.map(|id| id.to_string());
        let lamprey_channel_id = lamprey.map(|l| l.channel_id.to_string());
        let lamprey_room_id = lamprey.map(|l| l.room_id.to_string());
        let lamprey_last_id = lamprey.map(|l| l.last_id.to_string());
        let discord_guild_id = discord.map(|d| d.guild_id.to_string());
        let discord_parent_id = discord.and_then(|d| d.parent_id.as_ref().map(|id| id.to_string()));
        let discord_channel_id = discord.map(|d| d.channel_id.to_string());
        let discord_webhook_url = discord.map(|d| d.webhook_url.to_string());
        let discord_last_id = discord.map(|d| d.last_id.to_string());

        let discord_webhook_id =
            discord.and_then(|d| d.webhook_id.as_ref().map(|id| id.to_string()));

        query!(
            "UPDATE portal SET realm_id = ?, lamprey_channel_id = ?, lamprey_room_id = ?, lamprey_last_id = ?, discord_guild_id = ?, discord_parent_id = ?, discord_channel_id = ?, discord_webhook_url = ?, discord_webhook_id = ?, discord_last_id = ? WHERE id = ?",
            realm_id_str,
            lamprey_channel_id,
            lamprey_room_id,
            lamprey_last_id,
            discord_guild_id,
            discord_parent_id,
            discord_channel_id,
            discord_webhook_url,
            discord_webhook_id,
            discord_last_id,
            portal_id
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn portal_update_lamprey_last_id(
        &self,
        id: PortalId,
        last_id: lamprey::MessageId,
    ) -> Result<()> {
        sqlx::query("UPDATE portal SET lamprey_last_id = ? WHERE id = ?")
            .bind(last_id.to_string())
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn portal_update_discord_last_id(
        &self,
        id: PortalId,
        last_id: discord::MessageId,
    ) -> Result<()> {
        sqlx::query("UPDATE portal SET discord_last_id = ? WHERE id = ?")
            .bind(last_id.to_string())
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn portal_delete(&self, id: PortalId) -> Result<()> {
        let id = id.to_string();
        let mut txn = self.pool.begin().await?;
        sqlx::query(
            "DELETE FROM message_attachment WHERE message_id IN (SELECT id FROM message WHERE portal_id = ?)",
        )
        .bind(&id)
        .execute(&mut *txn)
        .await?;
        sqlx::query("DELETE FROM reaction WHERE portal_id = ?")
            .bind(&id)
            .execute(&mut *txn)
            .await?;
        sqlx::query("DELETE FROM message WHERE portal_id = ?")
            .bind(&id)
            .execute(&mut *txn)
            .await?;
        query!("DELETE FROM portal WHERE id = ?", id)
            .execute(&mut *txn)
            .await?;
        txn.commit().await?;
        Ok(())
    }

    async fn portal_list(&self) -> Result<Vec<Portal>> {
        let rows = query!("SELECT id, realm_id, lamprey_channel_id, lamprey_room_id, lamprey_last_id, discord_guild_id, discord_parent_id, discord_channel_id, discord_webhook_url, discord_webhook_id, discord_last_id FROM portal")
            .fetch_all(&self.pool)
            .await?;
        Ok(rows
            .into_iter()
            .map(|r| Portal {
                id: r.id.expect("portal id").parse::<Uuid>().unwrap().into(),
                realm_id: r.realm_id.map(|id| id.parse::<Uuid>().unwrap().into()),
                lamprey: r.lamprey_channel_id.map(|channel_id| PortalLamprey {
                    channel_id: channel_id.parse().unwrap(),
                    room_id: r.lamprey_room_id.as_ref().unwrap().parse().unwrap(),
                    last_id: r.lamprey_last_id.as_ref().unwrap().parse().unwrap(),
                }),
                discord: r.discord_channel_id.map(|channel_id| PortalDiscord {
                    guild_id: r.discord_guild_id.as_ref().unwrap().parse().unwrap(),
                    parent_id: r.discord_parent_id.as_ref().map(|id| id.parse().unwrap()),
                    channel_id: channel_id.parse().unwrap(),
                    webhook_url: r.discord_webhook_url.as_ref().unwrap().parse().unwrap(),
                    webhook_id: r.discord_webhook_id.as_ref().map(|id| id.parse().unwrap()),
                    last_id: r.discord_last_id.as_ref().unwrap().parse().unwrap(),
                }),
            })
            .collect())
    }

    async fn portal_get_by_discord_channel(
        &self,
        discord_channel_id: String,
    ) -> Result<Option<Portal>> {
        let r = query!("SELECT id, realm_id, lamprey_channel_id, lamprey_room_id, lamprey_last_id, discord_guild_id, discord_parent_id, discord_channel_id, discord_webhook_url, discord_webhook_id, discord_last_id FROM portal WHERE discord_channel_id = ?", discord_channel_id)
            .fetch_optional(&self.pool)
            .await?;

        Ok(r.map(|r| Portal {
            id: r.id.expect("portal id").parse::<Uuid>().unwrap().into(),
            realm_id: r.realm_id.map(|id| id.parse::<Uuid>().unwrap().into()),
            lamprey: r.lamprey_channel_id.map(|channel_id| PortalLamprey {
                channel_id: channel_id.parse().unwrap(),
                room_id: r.lamprey_room_id.as_ref().unwrap().parse().unwrap(),
                last_id: r.lamprey_last_id.as_ref().unwrap().parse().unwrap(),
            }),
            discord: r.discord_channel_id.map(|channel_id| PortalDiscord {
                guild_id: r.discord_guild_id.as_ref().unwrap().parse().unwrap(),
                parent_id: r.discord_parent_id.as_ref().map(|id| id.parse().unwrap()),
                channel_id: channel_id.parse().unwrap(),
                webhook_url: r.discord_webhook_url.as_ref().unwrap().parse().unwrap(),
                webhook_id: r.discord_webhook_id.as_ref().map(|id| id.parse().unwrap()),
                last_id: r.discord_last_id.as_ref().unwrap().parse().unwrap(),
            }),
        }))
    }

    async fn portal_get_by_lamprey_channel(
        &self,
        lamprey_channel_id: String,
    ) -> Result<Option<Portal>> {
        let r = query!("SELECT id, realm_id, lamprey_channel_id, lamprey_room_id, lamprey_last_id, discord_guild_id, discord_parent_id, discord_channel_id, discord_webhook_url, discord_webhook_id, discord_last_id FROM portal WHERE lamprey_channel_id = ?", lamprey_channel_id)
            .fetch_optional(&self.pool)
            .await?;

        Ok(r.map(|r| Portal {
            id: r.id.expect("portal id").parse::<Uuid>().unwrap().into(),
            realm_id: r.realm_id.map(|id| id.parse::<Uuid>().unwrap().into()),
            lamprey: r.lamprey_channel_id.map(|channel_id| PortalLamprey {
                channel_id: channel_id.parse().unwrap(),
                room_id: r.lamprey_room_id.as_ref().unwrap().parse().unwrap(),
                last_id: r.lamprey_last_id.as_ref().unwrap().parse().unwrap(),
            }),
            discord: r.discord_channel_id.map(|channel_id| PortalDiscord {
                guild_id: r.discord_guild_id.as_ref().unwrap().parse().unwrap(),
                parent_id: r.discord_parent_id.as_ref().map(|id| id.parse().unwrap()),
                channel_id: channel_id.parse().unwrap(),
                webhook_url: r.discord_webhook_url.as_ref().unwrap().parse().unwrap(),
                webhook_id: r.discord_webhook_id.as_ref().map(|id| id.parse().unwrap()),
                last_id: r.discord_last_id.as_ref().unwrap().parse().unwrap(),
            }),
        }))
    }

    async fn message_create(&self, portal_id: PortalId, message: Message) -> Result<()> {
        let source_platform = message.source_platform.to_string();
        let lamprey_message_id = message.lamprey_message_id.map(|id| id.to_string());
        let discord_message_id = message.discord_message_id.map(|id| id.to_string());
        let portal_id_str = portal_id.to_string();
        let message_id_str = message.id.to_string();

        let mut txn = self.pool.begin().await?;
        query!(
            "INSERT INTO message (id, portal_id, source_platform, lamprey_message_id, discord_message_id) VALUES (?, ?, ?, ?, ?)",
            message_id_str,
            portal_id_str,
            source_platform,
            lamprey_message_id,
            discord_message_id
        )
        .execute(&mut *txn)
        .await?;

        for (lamprey_media_id, discord_attachment_id) in message.attachments {
            let lamprey_media_str = lamprey_media_id.to_string();
            let discord_attachment_str = discord_attachment_id.to_string();
            query!(
                "INSERT INTO message_attachment (message_id, lamprey_media_id, discord_attachment_id) VALUES (?, ?, ?)",
                message_id_str,
                lamprey_media_str,
                discord_attachment_str
            )
            .execute(&mut *txn)
            .await?;
        }

        if let Some(ref l_id) = lamprey_message_id {
            query!(
                "UPDATE portal SET lamprey_last_id = MAX(lamprey_last_id, ?) WHERE id = ?",
                l_id,
                portal_id_str,
            )
            .execute(&mut *txn)
            .await?;
        }

        if let Some(ref d_id) = discord_message_id {
            query!(
                "UPDATE portal SET discord_last_id = MAX(discord_last_id, ?) WHERE id = ?",
                d_id,
                portal_id_str,
            )
            .execute(&mut *txn)
            .await?;
        }

        txn.commit().await?;
        Ok(())
    }

    async fn message_update(&self, portal_id: PortalId, message: Message) -> Result<()> {
        let portal_id_str = portal_id.to_string();
        let lamprey_message_id = message.lamprey_message_id.map(|id| id.to_string());
        let discord_message_id = message.discord_message_id.map(|id| id.to_string());

        let row = query!(
            "SELECT id FROM message WHERE portal_id = ? AND (lamprey_message_id = ? OR discord_message_id = ?)",
            portal_id_str,
            lamprey_message_id,
            discord_message_id
        )
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Err(anyhow::anyhow!("message not found"));
        };
        let message_id_str = row.id;

        let mut txn = self.pool.begin().await?;

        query!(
            "UPDATE message SET lamprey_message_id = ?, discord_message_id = ? WHERE id = ?",
            lamprey_message_id,
            discord_message_id,
            message_id_str
        )
        .execute(&mut *txn)
        .await?;

        query!(
            "DELETE FROM message_attachment WHERE message_id = ?",
            message_id_str
        )
        .execute(&mut *txn)
        .await?;

        for (lamprey_media_id, discord_attachment_id) in message.attachments {
            let lamprey_media_str = lamprey_media_id.to_string();
            let discord_attachment_str = discord_attachment_id.to_string();
            query!(
                "INSERT INTO message_attachment (message_id, lamprey_media_id, discord_attachment_id) VALUES (?, ?, ?)",
                message_id_str,
                lamprey_media_str,
                discord_attachment_str
            )
            .execute(&mut *txn)
            .await?;
        }

        txn.commit().await?;
        Ok(())
    }

    async fn message_get(&self, message_id: MessageId) -> Result<Option<Message>> {
        let message_id_str = message_id.to_string();
        let row = query!(
            "SELECT portal_id, source_platform, lamprey_message_id, discord_message_id FROM message WHERE id = ?",
            message_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = row {
            let attachments = query!(
                "SELECT lamprey_media_id, discord_attachment_id FROM message_attachment WHERE message_id = ?",
                message_id_str
            )
            .fetch_all(&self.pool)
            .await?;

            Ok(Some(Message {
                id: message_id,
                portal_id: row.portal_id.parse::<Uuid>().unwrap().into(),
                source_platform: row.source_platform.parse().unwrap(),
                lamprey_message_id: row.lamprey_message_id.map(|id| id.parse().unwrap()),
                discord_message_id: row.discord_message_id.map(|id| id.parse().unwrap()),
                attachments: attachments
                    .into_iter()
                    .map(|a| {
                        (
                            a.lamprey_media_id.parse().unwrap(),
                            a.discord_attachment_id.parse().unwrap(),
                        )
                    })
                    .collect(),
            }))
        } else {
            Ok(None)
        }
    }

    async fn message_delete_by_discord(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<()> {
        let discord_message_id_str = discord_message_id.to_string();
        let portal_id_str = portal_id.to_string();
        let message = query!(
            "SELECT id FROM message WHERE portal_id = ? AND discord_message_id = ?",
            portal_id_str,
            discord_message_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        if let Some(msg) = message {
            let message_id = msg.id;

            query!(
                "DELETE FROM message_attachment WHERE message_id = ?",
                message_id
            )
            .execute(&self.pool)
            .await?;

            query!("DELETE FROM message WHERE id = ?", message_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn message_delete_by_lamprey(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<()> {
        let lamprey_message_id_str = lamprey_message_id.to_string();
        let portal_id_str = portal_id.to_string();
        let message = query!(
            "SELECT id FROM message WHERE portal_id = ? AND lamprey_message_id = ?",
            portal_id_str,
            lamprey_message_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        if let Some(msg) = message {
            let message_id = msg.id;

            query!(
                "DELETE FROM message_attachment WHERE message_id = ?",
                message_id
            )
            .execute(&self.pool)
            .await?;

            query!("DELETE FROM message WHERE id = ?", message_id)
                .execute(&self.pool)
                .await?;
        }
        Ok(())
    }

    async fn message_get_by_lamprey_id(
        &self,
        portal_id: PortalId,
        lamprey_message_id: lamprey::MessageId,
    ) -> Result<Option<Message>> {
        let lamprey_message_id_str = lamprey_message_id.to_string();
        let portal_id_str = portal_id.to_string();
        let row = query!(
            "SELECT id, portal_id, source_platform, lamprey_message_id, discord_message_id FROM message WHERE portal_id = ? AND lamprey_message_id = ?",
            portal_id_str,
            lamprey_message_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = row {
            let attachments = query!(
                "SELECT lamprey_media_id, discord_attachment_id FROM message_attachment WHERE message_id = ?",
                row.id,
            )
            .fetch_all(&self.pool)
            .await?;

            Ok(Some(Message {
                id: row.id.unwrap().parse::<Uuid>().unwrap().into(),
                portal_id: row.portal_id.parse::<Uuid>().unwrap().into(),
                source_platform: row.source_platform.parse().unwrap(),
                lamprey_message_id: row.lamprey_message_id.map(|id| id.parse().unwrap()),
                discord_message_id: row.discord_message_id.map(|id| id.parse().unwrap()),
                attachments: attachments
                    .into_iter()
                    .map(|a| {
                        (
                            a.lamprey_media_id.parse().unwrap(),
                            a.discord_attachment_id.parse().unwrap(),
                        )
                    })
                    .collect(),
            }))
        } else {
            Ok(None)
        }
    }

    async fn message_get_by_discord_id(
        &self,
        portal_id: PortalId,
        discord_message_id: discord::MessageId,
    ) -> Result<Option<Message>> {
        let discord_message_id_str = discord_message_id.to_string();
        let portal_id_str = portal_id.to_string();
        let row = query!(
            "SELECT id, source_platform, lamprey_message_id, discord_message_id FROM message WHERE portal_id = ? AND discord_message_id = ?",
            portal_id_str,
            discord_message_id_str
        )
        .fetch_optional(&self.pool)
        .await?;

        if let Some(row) = row {
            let attachments = query!(
                "SELECT lamprey_media_id, discord_attachment_id FROM message_attachment WHERE message_id = ?",
                row.id,
            )
            .fetch_all(&self.pool)
            .await?;

            Ok(Some(Message {
                id: row.id.unwrap().parse::<Uuid>().unwrap().into(),
                portal_id,
                source_platform: row.source_platform.parse().unwrap(),
                lamprey_message_id: row.lamprey_message_id.map(|id| id.parse().unwrap()),
                discord_message_id: row.discord_message_id.map(|id| id.parse().unwrap()),
                attachments: attachments
                    .into_iter()
                    .map(|a| {
                        (
                            a.lamprey_media_id.parse().unwrap(),
                            a.discord_attachment_id.parse().unwrap(),
                        )
                    })
                    .collect(),
            }))
        } else {
            Ok(None)
        }
    }

    async fn puppet_create(&self, puppet: User) -> Result<()> {
        let source_platform = puppet.source_platform.to_string();
        let lamprey_id = puppet.lamprey_id.to_string();
        let discord_id = puppet.discord_id.to_string();
        let discord_avatar_url = puppet.discord_avatar_url.map(|u| u.to_string());
        let discord_banner_url = puppet.discord_banner_url.map(|u| u.to_string());

        query!(
            "INSERT OR REPLACE INTO \"user\" (source_platform, lamprey_id, discord_id, discord_avatar_url, discord_banner_url) VALUES (?, ?, ?, ?, ?)",
            source_platform,
            lamprey_id,
            discord_id,
            discord_avatar_url,
            discord_banner_url
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn puppet_get_by_lamprey_id(&self, lamprey_id: String) -> Result<Option<User>> {
        let row = query!(
            "SELECT source_platform, lamprey_id, discord_id, discord_avatar_url, discord_banner_url FROM \"user\" WHERE lamprey_id = ?",
            lamprey_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| User {
            source_platform: r.source_platform.parse().unwrap(),
            lamprey_id: r.lamprey_id.parse().unwrap(),
            discord_id: r.discord_id.parse().unwrap(),
            discord_avatar_url: r.discord_avatar_url,
            discord_banner_url: r.discord_banner_url,
        }))
    }

    async fn puppet_get_by_discord_id(&self, discord_id: String) -> Result<Option<User>> {
        let row = query!(
            "SELECT source_platform, lamprey_id, discord_id, discord_avatar_url, discord_banner_url FROM \"user\" WHERE discord_id = ?",
            discord_id
        )
        .fetch_optional(&self.pool)
        .await?;
        Ok(row.map(|r| User {
            source_platform: r.source_platform.parse().unwrap(),
            lamprey_id: r.lamprey_id.parse().unwrap(),
            discord_id: r.discord_id.parse().unwrap(),
            discord_avatar_url: r.discord_avatar_url,
            discord_banner_url: r.discord_banner_url,
        }))
    }

    async fn puppet_delete(&self, lamprey_id: String) -> Result<()> {
        query!("DELETE FROM \"user\" WHERE lamprey_id = ?", lamprey_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }
}
