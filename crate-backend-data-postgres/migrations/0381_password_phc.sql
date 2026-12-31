-- rust-argon2 2.1 and 3.0 both used these defaults. PHC uses unpadded
-- base64. As before, a missing salt or hash means no password.
alter table usr
    alter column password_hash type text using (
        '$argon2id$v=19$m=19456,t=2,p=1$'
        || rtrim(encode(password_salt, 'base64'), '=') || '$'
        || rtrim(encode(password_hash, 'base64'), '=')
    ),
    drop column password_salt;
