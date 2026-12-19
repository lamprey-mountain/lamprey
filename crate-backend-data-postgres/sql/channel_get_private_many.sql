select
    channel.id,
    channel.type as "ty: DbChannelType",
    u.message_id as "last_read_id?",
    coalesce(u.message_id < channel.last_message_id, true) as "is_unread!",
    coalesce(u.mention_count, 0) as "mention_count!",
    (
        channel.type in ('Dm', 'Gdm')
        and not exists (
            select 1 from dm_visible v
            where v.channel_id = channel.id and v.user_id = $2
        )
    ) as "hidden!",
    st.expires_at as "slowmode_thread_expire_at?"
from channel
left join unread u on u.channel_id = channel.id and u.user_id = $2
left join channel_slowmode_thread st
    on st.channel_id = channel.id and st.user_id = $2 and st.expires_at > now()
where channel.id = ANY($1)