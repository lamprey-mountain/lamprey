use common::v1::types::document::{
    ChannelDocument, DocumentArchived, DocumentArchivedPatch, DocumentKind, DocumentPatch,
    DocumentPublished, DocumentPublishedPatch,
};
use common::v1::types::error::{ApiError, ErrorCode};
use common::v1::types::repo::{
    BookmarkListParams, BookmarkPatch, BookmarkSource, BookmarkState, ChangeSource, RepoKind,
    RepoOwner,
};
use common::v1::types::util::Time;
use common::v1::types::{
    BookmarkId, ChangeId, ChannelId, DocumentId, FileId, PaginationQuery, RepoId, RoomId, UserId,
};
use lamprey_backend_data_postgres::data::Database;
use lamprey_backend_data_postgres::data::postgres::PostgresPool;
use lamprey_backend_data_postgres::{
    DbBookmarkCreate, DbChangeCreate, DbChangeFile, DbChangeFileContent, DbFileUpdate,
    DbRepoCreate, DbRepoFile, DbRepoFileContent, Error,
};
use sqlx::PgPool;

struct TestFixture {
    pool: PgPool,
    db: PostgresPool,
    user_id: UserId,
    room_id: RoomId,
}

impl TestFixture {
    async fn connect() -> Option<Self> {
        let url = std::env::var("TEST_DATABASE_URL").ok()?;
        let pool = PgPool::connect(&url)
            .await
            .expect("failed to connect to TEST_DATABASE_URL");
        let db = PostgresPool::new(pool.clone());

        let user_id = UserId::new();
        let room_id = RoomId::new();

        sqlx::query(
            "INSERT INTO usr (id, version_id, name, can_fork, totp_enabled, bot, system)
             VALUES ($1, $1, 'tester', false, false, false, false)",
        )
        .bind(*user_id)
        .execute(&pool)
        .await
        .expect("insert usr");

        sqlx::query(
            "INSERT INTO room (id, version_id, name, owner_id, public, type, security_require_mfa, security_require_sudo, afk_channel_timeout)
             VALUES ($1, $1, 'test-room', NULL, false, 'Default', false, false, 300)",
        )
        .bind(*room_id)
        .execute(&pool)
        .await
        .expect("insert room");

        Some(Self {
            pool,
            db,
            user_id,
            room_id,
        })
    }

    async fn create_channel(&self, ty: &str) -> ChannelId {
        let channel_id = ChannelId::new();
        sqlx::query(
            "INSERT INTO channel (id, version_id, creator_id, room_id, name, type, locked, nsfw, invitable, locked_roles)
             VALUES ($1, $1, $2, $3, 'test-chan', $4::channel_type, false, false, true, '{}')",
        )
        .bind(*channel_id)
        .bind(*self.user_id)
        .bind(*self.room_id)
        .bind(ty)
        .execute(&self.pool)
        .await
        .expect("insert channel");
        channel_id
    }
}

#[tokio::test]
async fn channel_document_roundtrip_and_partial_patch() {
    let Some(fx) = TestFixture::connect().await else {
        return;
    };

    let channel_id = fx.create_channel("Document").await;
    let repo_id = RepoId::from(*channel_id);
    let bookmark_id = BookmarkId::new();
    let doc_id = DocumentId::new();
    let file_id = FileId::from(*repo_id);

    let mut tx = fx.db.begin().await.unwrap();
    let (_repo, _bm, init_change) = tx
        .repo_create(DbRepoCreate {
            id: repo_id,
            kind: RepoKind::Prose,
            owner: RepoOwner::Channel { channel_id },
            creator_id: fx.user_id,
            default_bookmark_id: bookmark_id,
            default_bookmark_name: Some("main".to_string()),
        })
        .await
        .unwrap();

    tx.document_create(
        doc_id,
        DocumentKind::Prose,
        repo_id,
        bookmark_id,
        Some(vec![0, 0]),
    )
    .await
    .unwrap();

    tx.file_create(DbRepoFile {
        id: file_id,
        bookmark_id,
        parent_id: None,
        name: String::new(),
        content: DbRepoFileContent::Document {
            document_id: doc_id,
        },
    })
    .await
    .unwrap();

    let ch_doc = ChannelDocument {
        repo_id,
        default_bookmark_id: bookmark_id,
        default_document_id: doc_id,
        draft: false,
        archived: Some(DocumentArchived {
            archived_at: Time::now_utc(),
            reason: Some("frozen".to_string()),
        }),
        template: false,
        slug: Some("guide".to_string()),
        published: Some(DocumentPublished {
            time: Time::now_utc(),
            revision: BookmarkSource::Change {
                change_id: init_change.id,
            },
            unlisted: false,
        }),
    };
    tx.channel_document_insert(channel_id, &ch_doc)
        .await
        .unwrap();
    tx.commit().await.unwrap();

    // Verify channel_get deserializes ChannelDocument via channel_document_data view
    let mut rd = fx.db.begin_read().await.unwrap();
    let fetched = rd.channel_get(channel_id).await.unwrap();
    let doc_meta = fetched.document.expect("channel.document must deserialize");
    assert_eq!(doc_meta.repo_id, repo_id);
    assert_eq!(doc_meta.default_bookmark_id, bookmark_id);
    assert_eq!(doc_meta.default_document_id, doc_id);
    assert_eq!(
        doc_meta.archived.as_ref().and_then(|a| a.reason.as_deref()),
        Some("frozen")
    );
    assert_eq!(
        doc_meta.published.as_ref().map(|p| p.revision),
        Some(BookmarkSource::Change {
            change_id: init_change.id
        })
    );

    // Partial patch updating published.unlisted must preserve published.revision
    let mut tx = fx.db.begin().await.unwrap();
    tx.channel_document_update(
        channel_id,
        &DocumentPatch {
            draft: None,
            template: None,
            archived: Some(Some(DocumentArchivedPatch { reason: None })),
            slug: None,
            published: Some(Some(DocumentPublishedPatch {
                revision: None,
                unlisted: Some(true),
            })),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let mut rd = fx.db.begin_read().await.unwrap();
    let updated = rd.channel_document_get(channel_id).await.unwrap().unwrap();
    assert_eq!(
        updated.archived.as_ref().and_then(|a| a.reason.as_deref()),
        Some("frozen")
    );
    assert_eq!(
        updated.published.as_ref().map(|p| (p.revision, p.unlisted)),
        Some((
            BookmarkSource::Change {
                change_id: init_change.id
            },
            true
        ))
    );
}

#[tokio::test]
async fn file_tree_unique_nulls_cycle_rejection_and_cascade_delete() {
    let Some(fx) = TestFixture::connect().await else {
        return;
    };

    let channel_id = fx.create_channel("Scripts").await;
    let repo_id = RepoId::new();
    let bookmark_id = BookmarkId::new();

    let mut tx = fx.db.begin().await.unwrap();
    tx.repo_create(DbRepoCreate {
        id: repo_id,
        kind: RepoKind::Files,
        owner: RepoOwner::Channel { channel_id },
        creator_id: fx.user_id,
        default_bookmark_id: bookmark_id,
        default_bookmark_name: Some("main".to_string()),
    })
    .await
    .unwrap();

    let doc_a = DocumentId::new();
    let doc_b = DocumentId::new();
    let doc_c = DocumentId::new();
    for doc_id in [doc_a, doc_b, doc_c] {
        tx.document_create(doc_id, DocumentKind::Plain, repo_id, bookmark_id, None)
            .await
            .unwrap();
    }

    let file_a = FileId::new();
    let file_b = FileId::new();
    let file_c = FileId::new();

    // Create root file `index.js`
    tx.file_create(DbRepoFile {
        id: file_a,
        bookmark_id,
        parent_id: None,
        name: "index.js".to_string(),
        content: DbRepoFileContent::Document { document_id: doc_a },
    })
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Duplicate root name must fail (UNIQUE NULLS NOT DISTINCT)
    let mut dup_tx = fx.db.begin().await.unwrap();
    let dup = dup_tx
        .file_create(DbRepoFile {
            id: FileId::new(),
            bookmark_id,
            parent_id: None,
            name: "index.js".to_string(),
            content: DbRepoFileContent::Directory,
        })
        .await;
    assert!(dup.is_err(), "duplicate root filename should be rejected");
    dup_tx.rollback().await.unwrap();

    // Child under a Document inode (`./index.js/util.js`) and grandchild (`./index.js/util.js/leaf.js`)
    let mut tx = fx.db.begin().await.unwrap();
    tx.file_create(DbRepoFile {
        id: file_b,
        bookmark_id,
        parent_id: Some(file_a),
        name: "util.js".to_string(),
        content: DbRepoFileContent::Document { document_id: doc_b },
    })
    .await
    .unwrap();
    tx.file_create(DbRepoFile {
        id: file_c,
        bookmark_id,
        parent_id: Some(file_b),
        name: "leaf.js".to_string(),
        content: DbRepoFileContent::Document { document_id: doc_c },
    })
    .await
    .unwrap();

    // Set entrypoint to nested file_c so we verify deletion clears entrypoint_id
    tx.bookmark_update(
        repo_id,
        bookmark_id,
        BookmarkPatch {
            name: None,
            auto_name: None,
            description: None,
            auto_description: None,
            private: None,
            entrypoint_id: Some(Some(file_c)),
        },
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    // Moving file_a under itself must return FileCycle
    let mut tx = fx.db.begin().await.unwrap();
    let err = tx
        .file_update(
            bookmark_id,
            file_a,
            DbFileUpdate {
                parent_id: Some(Some(file_a)),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::ApiError(ApiError {
            code: ErrorCode::FileCycle,
            ..
        })
    ));
    tx.rollback().await.unwrap();

    // Moving file_a under its grandchild file_c must return FileCycle
    let mut tx = fx.db.begin().await.unwrap();
    let err = tx
        .file_update(
            bookmark_id,
            file_a,
            DbFileUpdate {
                parent_id: Some(Some(file_c)),
                ..Default::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        Error::ApiError(ApiError {
            code: ErrorCode::FileCycle,
            ..
        })
    ));
    tx.rollback().await.unwrap();

    // Deleting file_a cascades to file_b and file_c, marks all 3 docs read_only, and clears entrypoint_id
    let mut tx = fx.db.begin().await.unwrap();
    let deleted_docs = tx.file_delete(bookmark_id, file_a).await.unwrap();
    assert_eq!(deleted_docs.len(), 3);
    assert!(tx.file_list(bookmark_id).await.unwrap().is_empty());

    let bm = tx.bookmark_get(repo_id, bookmark_id).await.unwrap();
    assert_eq!(bm.entrypoint_id, None);
    for doc_id in [doc_a, doc_b, doc_c] {
        assert!(tx.document_get(doc_id).await.unwrap().read_only);
    }
    tx.commit().await.unwrap();
}

#[tokio::test]
async fn change_lca_snapshot_reuse_file_filter_and_bookmark_delete() {
    let Some(fx) = TestFixture::connect().await else {
        return;
    };

    let channel_id = fx.create_channel("Scripts").await;
    let repo_id = RepoId::new();
    let main_bm = BookmarkId::new();
    let feat_bm = BookmarkId::new();
    let doc_a = DocumentId::new();
    let doc_b = DocumentId::new();
    let file_a = FileId::new();
    let file_b = FileId::new();

    let mut tx = fx.db.begin().await.unwrap();
    let (_repo, _bm, c_init) = tx
        .repo_create(DbRepoCreate {
            id: repo_id,
            kind: RepoKind::Files,
            owner: RepoOwner::Channel { channel_id },
            creator_id: fx.user_id,
            default_bookmark_id: main_bm,
            default_bookmark_name: Some("main".to_string()),
        })
        .await
        .unwrap();

    tx.document_create(doc_a, DocumentKind::Plain, repo_id, main_bm, None)
        .await
        .unwrap();
    tx.document_create(doc_b, DocumentKind::Plain, repo_id, main_bm, None)
        .await
        .unwrap();

    let snap_a1 = tx.document_snapshot_create(doc_a, vec![1]).await.unwrap();
    let snap_b1 = tx.document_snapshot_create(doc_b, vec![2]).await.unwrap();
    let snap_a2 = tx.document_snapshot_create(doc_a, vec![3]).await.unwrap();
    let snap_b2 = tx.document_snapshot_create(doc_b, vec![4]).await.unwrap();

    // c1 (base): creates file_a (snap_a1) and file_b (snap_b1)
    let c1 = tx
        .change_create(DbChangeCreate {
            id: ChangeId::new(),
            repo_id,
            parents: vec![c_init.id],
            source: ChangeSource::Manual,
            authors: vec![fx.user_id],
            creator_id: Some(fx.user_id),
            summary: Some("base".to_string()),
            auto_summary: None,
            description: None,
            auto_description: None,
            stat_added: 10,
            stat_removed: 0,
            entrypoint_id: Some(file_a),
            files: vec![
                DbChangeFile {
                    id: file_a,
                    parent_id: None,
                    name: "a.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_a,
                        snapshot_id: snap_a1,
                    },
                },
                DbChangeFile {
                    id: file_b,
                    parent_id: None,
                    name: "b.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_b,
                        snapshot_id: snap_b1,
                    },
                },
            ],
        })
        .await
        .unwrap();

    // c2 (main): updates ONLY file_a -> snap_a2, reuses snap_b1!
    let c2 = tx
        .change_create(DbChangeCreate {
            id: ChangeId::new(),
            repo_id,
            parents: vec![c1.id],
            source: ChangeSource::Auto,
            authors: vec![fx.user_id],
            creator_id: None,
            summary: None,
            auto_summary: None,
            description: None,
            auto_description: None,
            stat_added: 5,
            stat_removed: 1,
            entrypoint_id: Some(file_a),
            files: vec![
                DbChangeFile {
                    id: file_a,
                    parent_id: None,
                    name: "a.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_a,
                        snapshot_id: snap_a2,
                    },
                },
                DbChangeFile {
                    id: file_b,
                    parent_id: None,
                    name: "b.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_b,
                        snapshot_id: snap_b1,
                    },
                },
            ],
        })
        .await
        .unwrap();

    // c3 (feature branch forked from c1): updates ONLY file_b -> snap_b2, reuses snap_a1!
    let c3 = tx
        .change_create(DbChangeCreate {
            id: ChangeId::new(),
            repo_id,
            parents: vec![c1.id],
            source: ChangeSource::Auto,
            authors: vec![fx.user_id],
            creator_id: None,
            summary: None,
            auto_summary: None,
            description: None,
            auto_description: None,
            stat_added: 7,
            stat_removed: 0,
            entrypoint_id: Some(file_a),
            files: vec![
                DbChangeFile {
                    id: file_a,
                    parent_id: None,
                    name: "a.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_a,
                        snapshot_id: snap_a1,
                    },
                },
                DbChangeFile {
                    id: file_b,
                    parent_id: None,
                    name: "b.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_b,
                        snapshot_id: snap_b2,
                    },
                },
            ],
        })
        .await
        .unwrap();

    // LCA(c2, c3) must be c1!
    assert_eq!(
        tx.change_lca(repo_id, c2.id, c3.id).await.unwrap(),
        Some(c1.id)
    );

    // c4 (merge of c2 and c3): LCA(c4, c3) must be c3!
    let c4 = tx
        .change_create(DbChangeCreate {
            id: ChangeId::new(),
            repo_id,
            parents: vec![c2.id, c3.id],
            source: ChangeSource::Merge,
            authors: vec![fx.user_id],
            creator_id: Some(fx.user_id),
            summary: Some("merge".to_string()),
            auto_summary: None,
            description: None,
            auto_description: None,
            stat_added: 0,
            stat_removed: 0,
            entrypoint_id: Some(file_a),
            files: vec![
                DbChangeFile {
                    id: file_a,
                    parent_id: None,
                    name: "a.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_a,
                        snapshot_id: snap_a2,
                    },
                },
                DbChangeFile {
                    id: file_b,
                    parent_id: None,
                    name: "b.js".to_string(),
                    content: DbChangeFileContent::Document {
                        document_id: doc_b,
                        snapshot_id: snap_b2,
                    },
                },
            ],
        })
        .await
        .unwrap();

    assert_eq!(
        tx.change_lca(repo_id, c4.id, c3.id).await.unwrap(),
        Some(c3.id)
    );
    assert_eq!(c4.parents, vec![c2.id, c3.id]);

    // Filter changes on main (head = c2) by file_b: ONLY c1 touched file_b (c2 reused snap_b1!)
    let b_changes = tx
        .change_list(
            repo_id,
            c2.id,
            Some(file_b),
            &[],
            PaginationQuery::default(),
        )
        .await
        .unwrap();
    assert_eq!(b_changes.items.len(), 1);
    assert_eq!(b_changes.items[0].id, c1.id);

    // Filter changes on main (head = c2) by file_a: c1 and c2 touched file_a
    let a_changes = tx
        .change_list(
            repo_id,
            c2.id,
            Some(file_a),
            &[],
            PaginationQuery::default(),
        )
        .await
        .unwrap();
    assert_eq!(a_changes.items.len(), 2);

    // Create feature bookmark + document, verify default cannot be deleted, deleting feature freezes its doc
    tx.bookmark_create(DbBookmarkCreate {
        id: feat_bm,
        repo_id,
        creator_id: fx.user_id,
        name: Some("feat".to_string()),
        auto_name: None,
        description: None,
        auto_description: None,
        head_id: c3.id,
        parent_id: Some(main_bm),
        private: false,
        state: BookmarkState::Active,
        entrypoint_id: None,
        thread_id: None,
    })
    .await
    .unwrap();

    let feat_doc = DocumentId::new();
    tx.document_create(
        feat_doc,
        DocumentKind::Plain,
        repo_id,
        feat_bm,
        Some(vec![9]),
    )
    .await
    .unwrap();

    // Cannot delete default bookmark
    let err = tx.bookmark_delete(repo_id, main_bm).await.unwrap_err();
    assert!(matches!(
        err,
        Error::ApiError(ApiError {
            code: ErrorCode::CannotDeleteDefaultBookmark,
            ..
        })
    ));

    // Delete feature bookmark -> feat_doc becomes read_only, bookmark disappears from list, historical c3 still readable!
    let frozen = tx.bookmark_delete(repo_id, feat_bm).await.unwrap();
    assert_eq!(frozen, vec![feat_doc]);
    assert!(tx.document_get(feat_doc).await.unwrap().read_only);

    let list = tx
        .bookmark_list(
            repo_id,
            fx.user_id,
            BookmarkListParams::default(),
            PaginationQuery::default(),
        )
        .await
        .unwrap();
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].id, main_bm);

    // Historical change c3 and its snapshot remain intact
    let c3_file_b = tx.change_file_get(repo_id, c3.id, file_b).await.unwrap();
    assert_eq!(
        c3_file_b.content,
        DbChangeFileContent::Document {
            document_id: doc_b,
            snapshot_id: snap_b2,
        }
    );
    assert_eq!(
        tx.document_snapshot_get(snap_b2).await.unwrap().snapshot,
        vec![4]
    );

    tx.commit().await.unwrap();
}
