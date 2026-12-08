with message_count as (
    select m.channel_id, count(*) as count
    from message m
    where m.deleted_at is null
    group by m.channel_id
),
member_count as (
    select channel_id, count(*) as count
    from thread_member
    where membership = 'Join'
    group by channel_id
),
permission_overwrites as (
    select target_id, json_agg(jsonb_build_object('id', actor_id, 'type', type, 'allow', allow, 'deny', deny)) as overwrites
    from permission_overwrite
    group by target_id
)
select
    channel.id,
    channel.type as "ty: DbChannelType",
    channel.room_id,
    channel.creator_id,
    channel.name,
    channel.version_id,
    channel.description,
    channel.auto_name,
    channel.auto_description,
    channel.url,
    channel.nsfw,
    channel.latest_seq,
    channel.locked,
    channel.locked_until,
    channel.locked_roles,
    channel.archived_at,
    channel.deleted_at,
    channel.parent_id,
    channel.position,
    channel.bitrate,
    channel.user_limit,
    channel.owner_id,
    channel.icon,
    channel.invitable,
    channel.auto_archive_duration,
    channel.default_auto_archive_duration,
    channel.slowmode_thread,
    channel.slowmode_message,
    channel.default_slowmode_message,
    channel.last_activity_at,
    channel.last_pin_timestamp,
    channel.pinned_thread_ids,
    coalesce(message_count.count, 0) as "message_count!",
    coalesce(member_count.count, 0) as "member_count!",
    channel.last_version_id as "last_version_id",
    channel.last_message_id as "last_message_id",
    coalesce(permission_overwrites.overwrites, '[]') as "permission_overwrites!",
    (SELECT json_agg(tag_id) FROM channel_tag WHERE channel_id = channel.id) as tags,
    (SELECT coalesce(COUNT(*), 0) FROM channel_tag WHERE channel_id = channel.id) AS "tag_count!",
    (SELECT cd.data FROM channel_document_data cd WHERE cd.channel_id = channel.id) as document,
    (SELECT row_to_json(cw.*) FROM channel_wiki cw WHERE cw.channel_id = channel.id) as wiki,
    (SELECT row_to_json(cc.*) FROM channel_calendar cc WHERE cc.channel_id = channel.id) as calendar
from channel
left join dm on dm.channel_id = channel.id
left join message_count on message_count.channel_id = channel.id
left join member_count on member_count.channel_id = channel.id
left join permission_overwrites on permission_overwrites.target_id = channel.id
left join thread_member tm on channel.id = tm.channel_id and tm.user_id = $1
inner join dm_visible dv on dv.channel_id = channel.id and dv.user_id = $1
where ((channel.type = 'Dm' and (dm.user_a_id = $1 or dm.user_b_id = $1))
    or (channel.type = 'Gdm' and tm.user_id is not null and tm.membership = 'Join'))
  and channel.last_version_id > $2 and channel.last_version_id < $3
order by (CASE WHEN $4 = 'f' THEN channel.last_version_id END), channel.last_version_id DESC
LIMIT $5
