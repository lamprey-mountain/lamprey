update media set deleted_at = now()
where id not in (select media_id from media_link)
and id not in (select media_id from repo_file where media_id is not null)
and id not in (select media_id from repo_change_file where media_id is not null)
and extract_timestamp_from_uuid_v7(id) < now() - interval '7 day';
