alter table role add column icon uuid references media(id) on delete set null;
alter type media_link_type add value 'RoleIcon';
