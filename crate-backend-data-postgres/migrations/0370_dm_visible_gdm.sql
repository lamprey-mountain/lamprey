-- existing gdms are visible for all joined members
insert into dm_visible (user_id, channel_id)
select tm.user_id, tm.channel_id
from thread_member tm
inner join channel c on c.id = tm.channel_id
where c.type = 'Gdm' and tm.membership = 'Join'
on conflict do nothing;
