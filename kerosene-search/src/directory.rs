//! tantivy s3 directory implementation

use std::collections::HashSet;
use std::fmt;
use std::io::{Error as IoError, Read, Result as IoResult, Write};
use std::ops::Range;
use std::os::unix::fs::FileExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use once_cell::sync::{Lazy, OnceCell};
use opendal::{Buffer, ErrorKind, Operator};
use tantivy::{
    Directory, HasLen,
    directory::{
        DirectoryLock, FileHandle, Lock, MmapDirectory, OwnedBytes, TerminatingWrite,
        WatchCallback, WatchCallbackList, WatchHandle, WritePtr,
        error::{DeleteError, LockError, OpenReadError, OpenWriteError},
    },
};
use tokio::runtime::Handle as TokioHandle;
use tokio::task::{JoinError, JoinSet};
use tracing::{debug, warn};

/// block size for chunked caching and streaming downloads (1 MiB)
const BLOCK_SIZE: usize = 1024 * 1024;

/// reads at or above this size (or covering at least half the file) stream the
/// full file to local cache and serve it via mmap instead of allocating a large
/// heap buffer
const FULL_CACHE_READ_THRESHOLD: usize = 4 * BLOCK_SIZE;

/// maximum number of 1 MiB block downloads to run concurrently per read
const MAX_CONCURRENT_BLOCK_DOWNLOADS: usize = 4;

/// upload chunk size for streaming multipart uploads (5 MiB, S3 minimum part size)
const UPLOAD_CHUNK_SIZE: usize = 5 * 1024 * 1024;

/// file extensions that are considered "hot" and should be eagerly downloaded in full
const HOT_EXTENSIONS: &[&str] = &["term", "json", "idx", "del", "fieldnorm"];

/// the index meta file, which readers watch for changes
const META_FILE: &str = "meta.json";

/// how long a blocking lock waits for the current holder before giving up
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// how long to sleep between attempts at a blocking lock
const LOCK_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// locks currently held by this process, keyed by the full object path
///
/// this only excludes other directory instances in the same process. a lock that
/// outlives a crashed process can never be detected as stale over object storage,
/// so cross-process locks would need a real lease to be safe.
static HELD_LOCKS: Lazy<Mutex<HashSet<String>>> = Lazy::new(|| Mutex::new(HashSet::new()));

/// a directory on object storage using a local filesystem cache
///
/// cached files are served through tantivy's [`MmapDirectory`] so segment pages
/// stay in kernel-evictable file-rss rather than heap anon-rss.
#[derive(Clone)]
pub struct ObjectDirectory {
    /// opendal operator to access s3
    blobs: Operator,

    /// tokio runtime to use the opendal operator with
    rt: TokioHandle,

    /// which directory to write inside of the object store
    base_path: PathBuf,

    /// location of the local filesystem cache
    cache_path: PathBuf,

    /// local mmap directory over `cache_path` for zero-copy, evictable reads
    mmap_dir: MmapDirectory,

    /// cache of object metadata keyed by normalized relative path
    cache_metadata: Arc<DashMap<PathBuf, ObjectMetadata>>,

    /// per-path locks to deduplicate concurrent full-file downloads
    download_locks: Arc<DashMap<PathBuf, Arc<Mutex<()>>>>,

    /// callbacks to fire when the index meta file changes
    watches: Arc<WatchCallbackList>,
}

/// a file on object storage that lazily populates the local cache and switches to mmap
#[derive(Debug)]
struct ObjectFile {
    rt: TokioHandle,
    blobs: Operator,
    mmap_dir: MmapDirectory,
    download_locks: Arc<DashMap<PathBuf, Arc<Mutex<()>>>>,
    remote_path: String,
    rel_path: PathBuf,
    cache_path: PathBuf,
    len: usize,
    mmap_handle: OnceCell<Arc<dyn FileHandle>>,
}

struct ObjectFileWrite {
    file: Option<std::fs::File>,
    rt: TokioHandle,
    blobs: Operator,
    remote_path: String,
    rel_path: PathBuf,
    cache_file_path: PathBuf,
    temp_path: PathBuf,
    cache_metadata: Arc<DashMap<PathBuf, ObjectMetadata>>,
    total_len: usize,
}

/// metadata for a file
#[derive(Debug, Clone)]
struct ObjectMetadata {
    /// the length of the file
    len: usize,
}

/// a lock held in this process, released on drop
struct HeldLock {
    key: String,
}

impl ObjectDirectory {
    pub fn new(blobs: Operator, rt: TokioHandle, base_path: PathBuf, cache_path: PathBuf) -> Self {
        std::fs::create_dir_all(&cache_path).expect("failed to create cache directory");
        let mmap_dir =
            MmapDirectory::open(&cache_path).expect("failed to open local mmap cache directory");
        Self {
            blobs,
            rt,
            base_path,
            cache_path,
            mmap_dir,
            cache_metadata: Arc::new(DashMap::new()),
            download_locks: Arc::new(DashMap::new()),
            watches: Arc::new(WatchCallbackList::default()),
        }
    }

    fn path_str(&self, rel_path: &Path) -> String {
        self.base_path.join(rel_path).to_str().unwrap().to_string()
    }

    /// get metadata for an object
    fn metadata(&self, rel_path: &Path) -> Result<ObjectMetadata, OpenReadError> {
        if let Some(meta) = self.cache_metadata.get(rel_path) {
            return Ok(meta.clone());
        }

        let p = self.path_str(rel_path);
        let meta = self.rt.block_on(self.blobs.stat(&p)).map_err(|err| {
            if err.kind() == ErrorKind::NotFound {
                OpenReadError::FileDoesNotExist(rel_path.to_path_buf())
            } else {
                OpenReadError::IoError {
                    io_error: Arc::new(IoError::new(std::io::ErrorKind::Other, err)),
                    filepath: rel_path.to_path_buf(),
                }
            }
        })?;

        let metadata = ObjectMetadata {
            len: meta.content_length() as usize,
        };
        self.cache_metadata
            .insert(rel_path.to_path_buf(), metadata.clone());
        Ok(metadata)
    }
}

impl fmt::Debug for ObjectDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectDirectory")
            .field("base_path", &self.base_path)
            .field("cache_path", &self.cache_path)
            .finish_non_exhaustive()
    }
}

impl Directory for ObjectDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        let rel_path = relative_path(path);
        let cache_file = self.cache_path.join(rel_path);
        let cached_len = std::fs::metadata(&cache_file)
            .ok()
            .map(|meta| meta.len() as usize);

        // If the full file is already present locally, delegate directly to
        // MmapDirectory so reads are zero-copy and stay in evictable file-rss.
        // This also keeps files readable after remote GC, as tantivy expects.
        if let Some(len) = cached_len {
            self.cache_metadata
                .entry(rel_path.to_path_buf())
                .or_insert(ObjectMetadata { len });
            match self.mmap_dir.get_file_handle(rel_path) {
                Ok(handle) => return Ok(handle),
                Err(OpenReadError::FileDoesNotExist(_)) => {
                    // Raced with a concurrent delete; fall through to remote metadata.
                }
                Err(err) => return Err(err),
            }
        }

        let len = self.metadata(rel_path)?.len;

        Ok(Arc::new(ObjectFile {
            rt: self.rt.clone(),
            blobs: self.blobs.clone(),
            mmap_dir: self.mmap_dir.clone(),
            download_locks: self.download_locks.clone(),
            remote_path: self.path_str(rel_path),
            rel_path: rel_path.to_path_buf(),
            cache_path: cache_file,
            len,
            mmap_handle: OnceCell::new(),
        }))
    }

    fn acquire_lock(&self, lock: &Lock) -> Result<DirectoryLock, LockError> {
        let key = self.path_str(relative_path(&lock.filepath));
        let start = Instant::now();

        loop {
            let acquired = HELD_LOCKS
                .lock()
                .map(|mut held| held.insert(key.clone()))
                .unwrap_or(false);
            if acquired {
                return Ok(DirectoryLock::from(Box::new(HeldLock { key })));
            }

            if !lock.is_blocking || start.elapsed() >= LOCK_TIMEOUT {
                return Err(LockError::LockBusy);
            }

            std::thread::sleep(LOCK_RETRY_INTERVAL);
        }
    }

    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        let rel_path = relative_path(path);
        let cache_file = self.cache_path.join(rel_path);
        let chunk_prefix = format!(
            "{}.",
            cache_file
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
        );

        match self.mmap_dir.delete(rel_path) {
            Ok(()) | Err(DeleteError::FileDoesNotExist(_)) => {}
            Err(err) => {
                warn!(path = ?rel_path, "failed to delete cached file via mmap_dir: {err}");
                let _ = std::fs::remove_file(&cache_file);
            }
        }

        // scan the actual parent directory of the file, not the root cache dir,
        // so chunks and temp files in subdirectories are found and deleted
        if chunk_prefix.len() > 1 {
            if let Some(parent) = cache_file.parent() {
                if let Ok(entries) = std::fs::read_dir(parent) {
                    for entry in entries.flatten() {
                        let file_name = entry.file_name();
                        let name_str = file_name.to_string_lossy();
                        if name_str.starts_with(&chunk_prefix)
                            && (name_str.ends_with(".chunk") || name_str.ends_with(".tmp"))
                        {
                            let entry_rel = rel_path.with_file_name(&file_name);
                            if self.mmap_dir.delete(&entry_rel).is_err() {
                                let _ = std::fs::remove_file(entry.path());
                            }
                        }
                    }
                }
            }
        }

        self.cache_metadata.remove(rel_path);
        self.download_locks.remove(rel_path);
        self.rt
            .block_on(self.blobs.delete(&self.path_str(rel_path)))
            .map_err(|err| DeleteError::IoError {
                io_error: Arc::new(IoError::new(std::io::ErrorKind::Other, err)),
                filepath: path.to_path_buf(),
            })
    }

    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        let rel_path = relative_path(path);
        if self.cache_path.join(rel_path).exists() {
            return Ok(true);
        }

        match self
            .rt
            .block_on(self.blobs.exists(&self.path_str(rel_path)))
        {
            Ok(exists) => Ok(exists),
            Err(err) => {
                if err.kind() == ErrorKind::NotFound {
                    Ok(false)
                } else {
                    Err(OpenReadError::IoError {
                        io_error: Arc::new(IoError::new(std::io::ErrorKind::Other, err)),
                        filepath: path.to_path_buf(),
                    })
                }
            }
        }
    }

    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        let rel_path = relative_path(path);
        let cache_file_path = self.cache_path.join(rel_path);
        if let Some(parent) = cache_file_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| OpenWriteError::IoError {
                io_error: Arc::new(err),
                filepath: path.to_path_buf(),
            })?;
        }

        let temp_path = temp_file_path(&cache_file_path);

        let file = std::fs::File::create(&temp_path).map_err(|err| OpenWriteError::IoError {
            io_error: Arc::new(err),
            filepath: path.to_path_buf(),
        })?;

        Ok(WritePtr::new(Box::new(ObjectFileWrite {
            file: Some(file),
            rt: self.rt.clone(),
            blobs: self.blobs.clone(),
            remote_path: self.path_str(rel_path),
            rel_path: rel_path.to_path_buf(),
            cache_file_path,
            temp_path,
            cache_metadata: self.cache_metadata.clone(),
            total_len: 0,
        })))
    }

    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        let rel_path = relative_path(path);
        let full_cache_path = self.cache_path.join(rel_path);
        if full_cache_path.exists() {
            return std::fs::read(&full_cache_path).map_err(|err| OpenReadError::IoError {
                io_error: Arc::new(err),
                filepath: path.to_path_buf(),
            });
        }

        let buf = self
            .rt
            .block_on(self.blobs.read(&self.path_str(rel_path)))
            .map_err(|err| {
                if err.kind() == ErrorKind::NotFound {
                    OpenReadError::FileDoesNotExist(path.to_path_buf())
                } else {
                    OpenReadError::IoError {
                        io_error: Arc::new(IoError::new(std::io::ErrorKind::Other, err)),
                        filepath: path.to_path_buf(),
                    }
                }
            })?
            .to_vec();

        // atomic write: temp file + rename, with parent dir creation
        if let Some(parent) = full_cache_path.parent() {
            std::fs::create_dir_all(parent).map_err(|err| OpenReadError::IoError {
                io_error: Arc::new(err),
                filepath: path.to_path_buf(),
            })?;
        }
        let tmp_path = temp_file_path(&full_cache_path);
        std::fs::write(&tmp_path, &buf).map_err(|err| OpenReadError::IoError {
            io_error: Arc::new(err),
            filepath: path.to_path_buf(),
        })?;
        std::fs::rename(&tmp_path, &full_cache_path).map_err(|err| OpenReadError::IoError {
            io_error: Arc::new(err),
            filepath: path.to_path_buf(),
        })?;

        Ok(buf)
    }

    fn atomic_write(&self, path: &Path, data: &[u8]) -> IoResult<()> {
        let rel_path = relative_path(path);
        let cache_file_path = self.cache_path.join(rel_path);

        // write to temp file first, then rename for atomicity
        if let Some(parent) = cache_file_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_path = temp_file_path(&cache_file_path);
        std::fs::write(&tmp_path, data)?;
        std::fs::rename(&tmp_path, &cache_file_path)?;

        // write remotely
        self.rt
            .block_on(self.blobs.write(&self.path_str(rel_path), data.to_vec()))
            .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;

        self.cache_metadata
            .insert(rel_path.to_path_buf(), ObjectMetadata { len: data.len() });

        if rel_path == Path::new(META_FILE) {
            // readers reload themselves through this callback
            drop(self.watches.broadcast());
        }

        Ok(())
    }

    fn sync_directory(&self) -> IoResult<()> {
        Ok(())
    }

    fn watch(&self, callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        Ok(self.watches.subscribe(callback))
    }
}

impl FileHandle for ObjectFile {
    fn read_bytes(&self, range: Range<usize>) -> IoResult<OwnedBytes> {
        if range.start >= range.end {
            return Ok(OwnedBytes::empty());
        }

        if let Some(handle) = self.mmap_handle.get() {
            return handle.read_bytes(range);
        }

        // if the file is already fully cached on disk, switch to mmap
        if self.cache_path.exists() {
            return self.read_from_mmap(range);
        }

        // stream hot files and large reads to disk in bounded 1 MiB chunks and
        // serve them through mmap so segment data stays out of anon-rss
        let range_len = range.end - range.start;
        if is_hot_file(&self.cache_path) || should_cache_full(range_len, self.len) {
            self.download_full_to_cache()?;
            return self.read_from_mmap(range);
        }

        // for small reads on cold files, use block-based caching
        self.read_bytes_blocked(range)
    }
}

impl HasLen for ObjectFile {
    fn len(&self) -> usize {
        self.len
    }
}

impl ObjectFile {
    fn read_from_mmap(&self, range: Range<usize>) -> IoResult<OwnedBytes> {
        let handle = self.mmap_handle.get_or_try_init(|| {
            self.mmap_dir
                .get_file_handle(&self.rel_path)
                .map_err(open_read_error_to_io)
        })?;
        handle.read_bytes(range)
    }

    /// stream the entire remote object to `self.cache_path` in bounded 1 MiB chunks,
    /// deduplicating concurrent downloads for the same path.
    fn download_full_to_cache(&self) -> IoResult<()> {
        let lock = self
            .download_locks
            .entry(self.rel_path.clone())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone();
        let _guard = lock.lock().unwrap_or_else(|e| e.into_inner());

        if self.cache_path.exists() {
            return Ok(());
        }

        debug!(path = ?self.remote_path, len = self.len, "streaming object file to cache");

        if let Some(parent) = self.cache_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let tmp_path = temp_file_path(&self.cache_path);
        let mut tmp_file = std::fs::File::create(&tmp_path)?;

        let stream_res: IoResult<()> = self.rt.block_on(async {
            let reader = self
                .blobs
                .reader(&self.remote_path)
                .await
                .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;

            let mut offset: u64 = 0;
            let total = self.len as u64;
            while offset < total {
                let end = (offset + BLOCK_SIZE as u64).min(total);
                let buf = reader
                    .read(offset..end)
                    .await
                    .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;
                if buf.is_empty() {
                    return Err(IoError::new(
                        std::io::ErrorKind::UnexpectedEof,
                        format!(
                            "unexpected EOF streaming {} at offset {offset}/{total}",
                            self.remote_path
                        ),
                    ));
                }
                offset += buf.len() as u64;
                write_buffer_to_file(&mut tmp_file, buf)?;
            }

            Ok(())
        });

        if let Err(err) = stream_res {
            drop(tmp_file);
            let _ = std::fs::remove_file(&tmp_path);
            return Err(err);
        }

        tmp_file.flush()?;
        drop(tmp_file);
        std::fs::rename(&tmp_path, &self.cache_path)?;
        Ok(())
    }

    /// read bytes using block-based caching. downloads only the 1 MiB blocks that
    /// overlap the requested range with bounded concurrency and persists them to disk.
    fn read_bytes_blocked(&self, range: Range<usize>) -> IoResult<OwnedBytes> {
        if range.start >= range.end {
            return Ok(OwnedBytes::empty());
        }

        let start_block = range.start / BLOCK_SIZE;
        let end_block = (range.end - 1) / BLOCK_SIZE;

        // 1. identify missing blocks and download them with bounded concurrency
        let mut missing_blocks = Vec::new();
        for idx in start_block..=end_block {
            if !self.block_path(idx).exists() {
                missing_blocks.push(idx);
            }
        }

        if !missing_blocks.is_empty() {
            self.rt.block_on(async {
                let mut set = JoinSet::new();
                let mut first_err: Option<IoError> = None;

                for idx in missing_blocks {
                    while set.len() >= MAX_CONCURRENT_BLOCK_DOWNLOADS {
                        if let Some(res) = set.join_next().await {
                            if let Err(e) = flatten_join_result(res) {
                                if first_err.is_none() {
                                    first_err = Some(e);
                                }
                            }
                        }
                    }
                    if first_err.is_some() {
                        break;
                    }

                    let blobs = self.blobs.clone();
                    let remote_path = self.remote_path.clone();
                    let block_path = self.block_path(idx);
                    let file_len = self.len;

                    set.spawn(async move {
                        let b_start = idx * BLOCK_SIZE;
                        let b_end = ((idx + 1) * BLOCK_SIZE).min(file_len);
                        let buf = blobs
                            .read_with(&remote_path)
                            .range(b_start as u64..b_end as u64)
                            .await
                            .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;

                        if let Some(parent) = block_path.parent() {
                            std::fs::create_dir_all(parent)?;
                        }
                        let tmp_path = temp_file_path(&block_path);
                        let mut f = std::fs::File::create(&tmp_path)?;
                        if let Err(err) = write_buffer_to_file(&mut f, buf).and_then(|()| f.flush())
                        {
                            drop(f);
                            let _ = std::fs::remove_file(&tmp_path);
                            return Err(err);
                        }
                        drop(f);
                        std::fs::rename(&tmp_path, &block_path)?;

                        Ok::<(), IoError>(())
                    });
                }

                while let Some(res) = set.join_next().await {
                    if let Err(e) = flatten_join_result(res) {
                        if first_err.is_none() {
                            first_err = Some(e);
                        }
                    }
                }

                if let Some(err) = first_err {
                    return Err(err);
                }
                Ok::<(), IoError>(())
            })?;
        }

        // 2. single-block reads can be served straight from an mmap of the chunk file
        if start_block == end_block {
            let chunk_rel = chunk_rel_path(&self.rel_path, start_block);
            let chunk_handle = self
                .mmap_dir
                .get_file_handle(&chunk_rel)
                .map_err(open_read_error_to_io)?;
            let b_start_offset = start_block * BLOCK_SIZE;
            let read_start = range.start - b_start_offset;
            let read_end = range.end.min(self.len) - b_start_offset;
            return chunk_handle.read_bytes(read_start..read_end);
        }

        // 3. small boundary-crossing reads (< FULL_CACHE_READ_THRESHOLD) assemble from chunks
        let mut out_buf = vec![0u8; range.end - range.start];
        let mut bytes_written = 0;

        for idx in start_block..=end_block {
            let file = std::fs::File::open(self.block_path(idx))?;
            let b_start_offset = idx * BLOCK_SIZE;
            let read_start = range.start.max(b_start_offset) - b_start_offset;
            let read_end = range.end.min((idx + 1) * BLOCK_SIZE).min(self.len) - b_start_offset;
            let len = read_end.saturating_sub(read_start);

            file.read_exact_at(
                &mut out_buf[bytes_written..bytes_written + len],
                read_start as u64,
            )?;
            bytes_written += len;
        }

        Ok(OwnedBytes::new(out_buf))
    }

    /// get the local cache path for a specific block of this file
    fn block_path(&self, block_idx: usize) -> PathBuf {
        chunk_file_path(&self.cache_path, block_idx)
    }
}

impl Write for ObjectFileWrite {
    fn write(&mut self, buf: &[u8]) -> IoResult<usize> {
        if let Some(file) = &mut self.file {
            file.write_all(buf)?;
        }
        self.total_len += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> IoResult<()> {
        if let Some(file) = &mut self.file {
            file.flush()?;
        }
        Ok(())
    }
}

impl TerminatingWrite for ObjectFileWrite {
    fn terminate_ref(&mut self, _: tantivy::directory::AntiCallToken) -> IoResult<()> {
        if let Some(mut file) = self.file.take() {
            file.flush()?;
        }

        // streaming multipart upload with bounded chunk size and concurrency to cap heap usage
        let mut file = std::fs::File::open(&self.temp_path)?;
        let mut remaining = file.metadata()?.len() as usize;
        self.rt.block_on(async {
            let mut writer = self
                .blobs
                .writer_with(&self.remote_path)
                .chunk(UPLOAD_CHUNK_SIZE)
                .concurrent(1)
                .await
                .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;

            while remaining > 0 {
                let chunk_len = remaining.min(UPLOAD_CHUNK_SIZE);
                let mut buf = vec![0u8; chunk_len];
                file.read_exact(&mut buf)?;
                remaining -= chunk_len;
                writer
                    .write(buf)
                    .await
                    .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;
            }

            writer
                .close()
                .await
                .map_err(|err| IoError::new(std::io::ErrorKind::Other, err))?;
            Ok::<(), IoError>(())
        })?;
        drop(file);

        // rename temp file to cache file
        std::fs::rename(&self.temp_path, &self.cache_file_path)?;

        self.cache_metadata.insert(
            self.rel_path.clone(),
            ObjectMetadata {
                len: self.total_len,
            },
        );
        Ok(())
    }
}

impl Drop for ObjectFileWrite {
    fn drop(&mut self) {
        drop(self.file.take());
        if self.temp_path.exists() {
            let _ = std::fs::remove_file(&self.temp_path);
        }
    }
}

impl Drop for HeldLock {
    fn drop(&mut self) {
        if let Ok(mut held) = HELD_LOCKS.lock() {
            held.remove(&self.key);
        }
    }
}

fn relative_path(path: &Path) -> &Path {
    path.strip_prefix("/").unwrap_or(path)
}

fn is_hot_file(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(|ext| HOT_EXTENSIONS.contains(&ext))
}

fn should_cache_full(range_len: usize, file_len: usize) -> bool {
    range_len >= FULL_CACHE_READ_THRESHOLD || range_len.saturating_mul(2) >= file_len
}

fn temp_file_path(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    target.with_file_name(format!("{name}.{}.tmp", uuid::Uuid::new_v4()))
}

fn chunk_file_path(target: &Path, block_idx: usize) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    target.with_file_name(format!("{name}.{block_idx}.chunk"))
}

fn chunk_rel_path(rel_path: &Path, block_idx: usize) -> PathBuf {
    chunk_file_path(rel_path, block_idx)
}

fn write_buffer_to_file(file: &mut std::fs::File, buf: Buffer) -> IoResult<()> {
    for chunk in buf {
        file.write_all(&chunk)?;
    }
    Ok(())
}

fn open_read_error_to_io(err: OpenReadError) -> IoError {
    match err {
        OpenReadError::FileDoesNotExist(path) => IoError::new(
            std::io::ErrorKind::NotFound,
            format!("missing file: {path:?}"),
        ),
        OpenReadError::IoError { io_error, .. } => {
            IoError::new(io_error.kind(), io_error.to_string())
        }
        OpenReadError::IncompatibleIndex(err) => {
            IoError::new(std::io::ErrorKind::Other, format!("{err:?}"))
        }
    }
}

fn flatten_join_result(res: Result<IoResult<()>, JoinError>) -> IoResult<()> {
    match res {
        Ok(inner) => inner,
        Err(err) => Err(IoError::new(
            std::io::ErrorKind::Other,
            format!("block download task failed: {err}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_dirs() -> (PathBuf, PathBuf, PathBuf, Operator) {
        let root =
            std::env::temp_dir().join(format!("kerosene-search-test-{}", uuid::Uuid::new_v4()));
        let remote_root = root.join("remote");
        let cache_root = root.join("cache");
        std::fs::create_dir_all(&remote_root).unwrap();
        std::fs::create_dir_all(&cache_root).unwrap();

        let blobs =
            Operator::new(opendal::services::Fs::default().root(remote_root.to_str().unwrap()))
                .unwrap();
        (root, remote_root, cache_root, blobs)
    }

    #[test]
    fn write_read_cached_and_cold_hot_file_via_mmap() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (root, _remote, cache_root, blobs) = test_dirs();

        let dir = ObjectDirectory::new(
            blobs.clone(),
            rt.handle().clone(),
            PathBuf::from("idx"),
            cache_root.clone(),
        );

        let payload = b"hello mmap world".repeat(1024);
        let rel = Path::new("segment.term");
        let mut writer = dir.open_write(rel).unwrap();
        writer.write_all(&payload).unwrap();
        writer.terminate().unwrap();

        // Warm cache path (direct MmapDirectory handle)
        let handle = dir.get_file_handle(rel).unwrap();
        assert_eq!(handle.len(), payload.len());
        assert_eq!(
            handle.read_bytes(0..payload.len()).unwrap().as_slice(),
            payload.as_slice()
        );

        // Cold cache path: drop local cache file and re-open; hot file streams to disk + mmaps
        std::fs::remove_file(cache_root.join(rel)).unwrap();
        let dir2 = ObjectDirectory::new(
            blobs,
            rt.handle().clone(),
            PathBuf::from("idx"),
            cache_root.clone(),
        );
        let handle2 = dir2.get_file_handle(rel).unwrap();
        assert_eq!(
            handle2.read_bytes(10..100).unwrap().as_slice(),
            &payload[10..100]
        );
        assert!(cache_root.join(rel).exists());

        dir2.delete(rel).unwrap();
        assert!(!cache_root.join(rel).exists());
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn blocked_reads_and_delete_cleanup_chunks() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (root, _remote, cache_root, blobs) = test_dirs();

        // Write a 6 MiB non-hot file directly to remote storage so local cache is cold
        let total_len = 6 * BLOCK_SIZE;
        let payload: Vec<u8> = (0..total_len).map(|i| (i % 251) as u8).collect();
        rt.block_on(blobs.write("idx/seg.store", payload.clone()))
            .unwrap();

        let dir = ObjectDirectory::new(
            blobs,
            rt.handle().clone(),
            PathBuf::from("idx"),
            cache_root.clone(),
        );

        let rel = Path::new("seg.store");
        let handle = dir.get_file_handle(rel).unwrap();

        // 1. Small single-block read -> caches only block 1 and serves via mmap
        let single_range = (BLOCK_SIZE + 123)..(BLOCK_SIZE + 4096);
        assert_eq!(
            handle.read_bytes(single_range.clone()).unwrap().as_slice(),
            &payload[single_range]
        );
        assert!(cache_root.join("seg.store.1.chunk").exists());
        assert!(!cache_root.join("seg.store").exists());

        // 2. Small cross-block read (< 4 MiB) -> caches blocks 2 & 3
        let cross_range = (3 * BLOCK_SIZE - 512)..(3 * BLOCK_SIZE + 512);
        assert_eq!(
            handle.read_bytes(cross_range.clone()).unwrap().as_slice(),
            &payload[cross_range]
        );
        assert!(cache_root.join("seg.store.2.chunk").exists());
        assert!(cache_root.join("seg.store.3.chunk").exists());

        // 3. Large read (>= 4 MiB) -> streams full file to cache and serves via mmap
        let large_range = 0..(5 * BLOCK_SIZE);
        assert_eq!(
            handle.read_bytes(large_range.clone()).unwrap().as_slice(),
            &payload[large_range]
        );
        assert!(cache_root.join("seg.store").exists());

        // 4. Delete removes the main file AND all .chunk files
        dir.delete(rel).unwrap();
        assert!(!cache_root.join("seg.store").exists());
        assert!(!cache_root.join("seg.store.1.chunk").exists());
        assert!(!cache_root.join("seg.store.2.chunk").exists());
        assert!(!cache_root.join("seg.store.3.chunk").exists());

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn empty_file_roundtrip() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (root, _remote, cache_root, blobs) = test_dirs();

        let dir = ObjectDirectory::new(
            blobs,
            rt.handle().clone(),
            PathBuf::from("idx"),
            cache_root.clone(),
        );

        let rel = Path::new("empty.pos");
        let writer = dir.open_write(rel).unwrap();
        writer.terminate().unwrap();

        let handle = dir.get_file_handle(rel).unwrap();
        assert_eq!(handle.len(), 0);
        assert!(handle.read_bytes(0..0).unwrap().is_empty());

        dir.delete(rel).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }
}
