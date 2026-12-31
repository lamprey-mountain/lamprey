-- Hash the exact UTF-8 bytes clients already send. NULL stays NULL.
alter table application
    alter column oauth_secret type bytea using sha256(convert_to(oauth_secret, 'UTF8'));
alter table application rename column oauth_secret to oauth_secret_hash;
alter table application
    add constraint application_oauth_secret_hash_length check (octet_length(oauth_secret_hash) = 32);
