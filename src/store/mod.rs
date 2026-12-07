//! Private canonical mirror. No editor drafts, credentials, or mutation journal.
use std::{
    fs::{self, DirBuilder, File, OpenOptions},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard,
        atomic::{AtomicBool, Ordering},
    },
};

use anyhow::{Result, anyhow, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

use crate::{
    api::{self, Client, Kind, Note, NoteState, Organization, Page, Redemption, ResourceType},
    platform::{Keyring, Secret},
};

#[cfg(test)]
mod fixture_tests;
#[cfg(test)]
pub(crate) mod journal;
#[cfg(test)]
mod tests;

pub struct Mirror {
    db: Mutex<Connection>,
    client: Mutex<Client>,
    _lock: File,
}

#[derive(Clone)]
pub struct Status {
    pub origin: Option<String>,
    pub bound: bool,
    pub complete: bool,
    pub until: Option<i64>,
    pub cursor: i64,
}

struct Profile {
    status: Status,
    reference: String,
    device: String,
    realm: Option<String>,
    generation: Option<String>,
}

pub struct Entry {
    pub id: String,
    pub title: String,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CacheScope(String, String);

#[cfg(test)]
impl CacheScope {
    pub(crate) fn synthetic() -> Self {
        Self("synthetic-origin".into(), "synthetic-realm".into())
    }
}

pub(crate) fn scan_cached(
    mut visit: impl FnMut(&CacheScope, String, String, String),
) -> Result<()> {
    scan_cache_at(&profile_root()?, &mut visit)
}

fn scan_cache_at(
    root: &Path,
    visit: &mut impl FnMut(&CacheScope, String, String, String),
) -> Result<()> {
    fn private(path: &Path, directory: bool) -> Result<bool> {
        match fs::symlink_metadata(path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(err.into()),
            Ok(meta) => {
                ensure!(
                    private_file_metadata(&meta)
                        && if directory {
                            meta.is_dir()
                        } else {
                            meta.is_file() && meta.nlink() == 1
                        },
                    "Cache path is not private."
                );
                Ok(true)
            }
        }
    }
    let path = root.join("mirror.sqlite3");
    if !private(root, true)? || !private(&path, false)? {
        return Ok(());
    }
    let db = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )
    .map_err(db_error)?;
    db.busy_timeout(std::time::Duration::from_millis(300))
        .map_err(db_error)?;
    db.execute_batch("PRAGMA trusted_schema=OFF;")
        .map_err(db_error)?;
    ensure!(
        db.pragma_query_value(None, "user_version", |r| r.get::<_, i64>(0))
            .map_err(db_error)?
            == 1,
        "Unsupported paired cache version."
    );
    let mut query = db.prepare("SELECT reference, realm, id, title, body FROM profile JOIN note_search WHERE singleton=0 AND realm IS NOT NULL").map_err(db_error)?;
    let mut rows = query.query([]).map_err(db_error)?;
    while let Some(r) = rows.next().map_err(db_error)? {
        let scope = CacheScope(r.get(0).map_err(db_error)?, r.get(1).map_err(db_error)?);
        visit(
            &scope,
            r.get(2).map_err(db_error)?,
            r.get(3).map_err(db_error)?,
            r.get(4).map_err(db_error)?,
        );
    }
    Ok(())
}

pub enum SyncResult {
    Complete,
    Paused,
}

const SCHEMA: &str = "
CREATE TABLE profile (
    singleton INTEGER PRIMARY KEY CHECK(singleton=0),
    reference TEXT NOT NULL, device TEXT NOT NULL, origin TEXT, realm TEXT, generation TEXT,
    cursor INTEGER NOT NULL DEFAULT 0, watermark INTEGER, complete INTEGER NOT NULL DEFAULT 0
);
CREATE TABLE snapshots (
    type TEXT NOT NULL, id TEXT NOT NULL, revision INTEGER NOT NULL, raw TEXT NOT NULL,
    PRIMARY KEY(type, id)
);
CREATE VIRTUAL TABLE note_search USING fts5(id UNINDEXED, title, body, prefix='2 3');
PRAGMA user_version=1;";

fn db_error(_: rusqlite::Error) -> anyhow::Error {
    anyhow!(
        "Could not use the private mirror database. Check permissions and free space; do not delete the profile to retry."
    )
}

fn save_snapshot(tx: &Connection, kind: &str, id: &str, revision: i64, raw: &str) -> Result<i64> {
    tx.query_row(
        "INSERT INTO snapshots(type,id,revision,raw) VALUES(?1,?2,?3,?4)
        ON CONFLICT(type,id) DO UPDATE SET revision=excluded.revision,raw=excluded.raw
        WHERE snapshots.revision < excluded.revision RETURNING rowid",
        params![kind, id, revision, raw],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_error)?
    .ok_or_else(|| anyhow!("Snapshot revision moved backwards. This page was not stored."))
}

fn private_file_metadata(meta: &fs::Metadata) -> bool {
    // Effective user owns the store; even another user's mode-0700 path isn't accepted.
    meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

fn profile_root() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os("NODUS_MIRROR_DIR").map(PathBuf::from) {
        ensure!(
            path.is_absolute(),
            "NODUS_MIRROR_DIR must be an absolute private profile path."
        );
        return Ok(path);
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/share")))
        .ok_or_else(|| anyhow!("No XDG data directory is available."))?;
    Ok(data.join("nodus-desktop-mirror"))
}

impl Mirror {
    pub fn open_default() -> Result<Self> {
        let path = profile_root()?;
        if std::env::var_os("NODUS_MIRROR_DIR").is_none() {
            fs::create_dir_all(
                path.parent()
                    .ok_or_else(|| anyhow!("Invalid mirror path."))?,
            )?;
        }
        Self::open(&path, Client::new())
    }

    pub fn open_cached() -> Result<Self> {
        Self::open_profile(&profile_root()?, Client::new(), false)
    }

    fn open(root: &Path, client: Client) -> Result<Self> {
        Self::open_profile(root, client, true)
    }

    fn open_profile(root: &Path, client: Client, create: bool) -> Result<Self> {
        let unavailable = || {
            anyhow!(
                "Could not open the private mirror profile. Check its directory and permissions."
            )
        };
        if create {
            match DirBuilder::new().mode(0o700).create(root) {
                Ok(()) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(_) => return Err(unavailable()),
            }
        }
        let root_file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(root)
            .map_err(|_| unavailable())?;
        ensure!(
            private_file_metadata(&root_file.metadata().map_err(|_| unavailable())?),
            unavailable()
        );
        root_file.try_lock().map_err(|_| {
            anyhow!(
                "The private mirror profile is already open. Close the other window, then retry."
            )
        })?;
        let path = root.join("mirror.sqlite3");
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(create)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&path)
            .map_err(|_| unavailable())?;
        let meta = file.metadata().map_err(|_| unavailable())?;
        ensure!(
            meta.is_file() && meta.nlink() == 1 && private_file_metadata(&meta),
            unavailable()
        );
        let mut db = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NOFOLLOW,
        )
        .map_err(db_error)?;
        db.execute_batch(
            "PRAGMA temp_store=MEMORY; PRAGMA synchronous=FULL; PRAGMA trusted_schema=OFF;",
        )
        .map_err(db_error)?;
        match db
            .query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))
            .map_err(db_error)?
        {
            0 if create => {
                let tx = db.transaction().map_err(db_error)?;
                tx.execute_batch(SCHEMA).map_err(db_error)?;
                tx.execute(
                    "INSERT INTO profile(singleton, reference, device) VALUES(0, ?1, ?2)",
                    params![api::random::<24>()?, api::random::<16>()?],
                )
                .map_err(db_error)?;
                tx.commit().map_err(db_error)?;
                root_file.sync_all().map_err(|_| unavailable())?;
            }
            1 => (),
            _ => bail!("Unsupported mirror database version; the profile was not modified."),
        }
        Ok(Self {
            db: Mutex::new(db),
            client: Mutex::new(client),
            _lock: root_file,
        })
    }

    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| anyhow!("Mirror worker stopped. Restart to reopen your cached library."))
    }

    fn profile(&self) -> Result<Profile> {
        self.db()?.query_row("SELECT reference, device, origin, realm, generation, cursor, watermark, complete FROM profile WHERE singleton=0", [], |r| {
            let realm: Option<String> = r.get(3)?;
            Ok(Profile {
                reference: r.get(0)?, device: r.get(1)?, generation: r.get(4)?,
                status: Status { origin: r.get(2)?, bound: realm.is_some(), cursor: r.get(5)?, until: r.get(6)?, complete: r.get(7)? }, realm,
            })
        }).map_err(db_error)
    }

    pub fn status(&self) -> Result<Status> {
        Ok(self.profile()?.status)
    }

    pub fn browse(&self, query: &str) -> Result<(Vec<Entry>, bool)> {
        let db = self.db()?;
        let words: Vec<_> = query
            .split_whitespace()
            .take(12)
            .map(|word| format!("\"{}\"*", word.replace('"', "\"\"")))
            .collect();
        let mut statement = db.prepare(if words.is_empty() {
            "SELECT id, title FROM note_search ORDER BY title COLLATE NOCASE, id LIMIT 201"
        } else {
            "SELECT id, title FROM note_search WHERE note_search MATCH ?1 ORDER BY bm25(note_search, 0, 5, 1), id LIMIT 201"
        }).map_err(db_error)?;
        fn entry(row: &rusqlite::Row<'_>) -> rusqlite::Result<Entry> {
            Ok(Entry {
                id: row.get(0)?,
                title: row.get(1)?,
            })
        }
        let rows = if words.is_empty() {
            statement.query_map([], entry)
        } else {
            statement.query_map([words.join(" AND ")], entry)
        }
        .map_err(db_error)?;
        let mut notes = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(db_error)?;
        let more = notes.len() > 200;
        notes.truncate(200);
        Ok((notes, more))
    }

    #[cfg(test)]
    pub fn note(&self, id: &str) -> Result<Option<Note>> {
        self.scoped_note(id, None)
    }

    pub(crate) fn scoped_note(&self, id: &str, scope: Option<&CacheScope>) -> Result<Option<Note>> {
        let db = self.db()?;
        if let Some(scope) = scope {
            let matches: bool = db.query_row("SELECT EXISTS(SELECT 1 FROM profile WHERE singleton=0 AND reference=?1 AND realm=?2)",
                params![scope.0, scope.1], |r| r.get(0)).map_err(db_error)?;
            ensure!(matches, "The paired cache changed. Search again.");
        }
        let raw = db
            .query_row(
                "SELECT raw FROM snapshots WHERE type='note' AND id=?1",
                [id],
                |r| r.get::<_, String>(0),
            )
            .optional()
            .map_err(db_error)?;
        raw.map(|raw| serde_json::from_str(&raw).map_err(|_| anyhow!("Cached note is unreadable.")))
            .transpose()
            .map(|note| note.filter(|note: &Note| note.state == NoteState::Live))
    }

    /// `input=None` only resumes evidence already in Secret Service; it never creates a new grant.
    pub fn refresh(
        &self,
        input: Option<(String, Zeroizing<String>)>,
        pause: &AtomicBool,
    ) -> Result<SyncResult> {
        self.run(input, pause, |_| {})
    }

    fn run(
        &self,
        input: Option<(String, Zeroizing<String>)>,
        pause: &AtomicBool,
        on_commit: impl Fn(Status),
    ) -> Result<SyncResult> {
        self.run_scoped(input, pause, on_commit, None)
    }

    fn run_scoped(
        &self,
        input: Option<(String, Zeroizing<String>)>,
        pause: &AtomicBool,
        on_commit: impl Fn(Status),
        expected_realm: Option<&str>,
    ) -> Result<SyncResult> {
        let client = self
            .client
            .try_lock()
            .map_err(|_| anyhow!("A mirror operation is already running."))?;
        let profile = self.profile()?;
        ensure!(
            !(profile.status.bound && input.is_some()),
            "This profile is already paired. Refresh it instead."
        );
        let stored = Keyring::read(&profile.reference)?;
        let mut state = match stored {
            Some(Secret::Pending { .. }) | Some(Secret::Paired { .. }) => {
                ensure!(
                    input.is_none(),
                    "A protected pairing already exists. Use Retry pairing; a new code was not sent."
                );
                stored.unwrap()
            }
            None if profile.status.origin.is_some() => bail!(
                "Protected pairing data is missing. The earlier outcome is unknown; keep this profile and start a new Web pairing in a separate profile."
            ),
            None | Some(Secret::Rejected) => {
                let Some((origin, code)) = input else {
                    bail!(
                        "No protected pairing to retry. Enter a new pairing code from Nodus Web."
                    );
                };
                let origin = api::origin(&origin)?;
                ensure!(
                    profile
                        .status
                        .origin
                        .as_ref()
                        .is_none_or(|old| *old == origin),
                    "This profile is tied to its original HTTPS origin. Use a separate profile for another server."
                );
                let pending = Secret::Pending {
                    origin,
                    request: Redemption::new(&code, &profile.device)?,
                };
                Keyring::write(&profile.reference, &pending)?;
                pending
            }
        };
        if let Secret::Pending { origin, request } = &state {
            let canonical = api::origin(origin)?;
            ensure!(
                *origin == canonical
                    && profile
                        .status
                        .origin
                        .as_ref()
                        .is_none_or(|old| old == origin)
                    && request.device_id == profile.device
                    && !profile.status.bound,
                "Protected pairing does not match this profile. No request was sent."
            );
            // Durable marker before the first send: a missing keyring item is now an unknown outcome.
            self.db()?
                .execute("UPDATE profile SET origin=?1 WHERE singleton=0", [origin])
                .map_err(db_error)?;
            if pause.load(Ordering::Relaxed) {
                return Ok(SyncResult::Paused);
            }
            match client.redeem(origin, request)? {
                Some(token) => {
                    let paired = Secret::Paired {
                        origin: origin.clone(),
                        token,
                    };
                    Keyring::write(&profile.reference, &paired)?;
                    state = paired;
                }
                None => {
                    Keyring::write(&profile.reference, &Secret::Rejected)?;
                    bail!(
                        "The server rejected this code. Issue a fresh code in Nodus Web and choose Pair and read."
                    );
                }
            }
        }
        let Secret::Paired { origin, token } = &state else {
            unreachable!()
        };
        ensure!(
            api::origin(origin)? == *origin
                && self.status()?.origin.as_ref() == Some(origin)
                && profile
                    .generation
                    .as_ref()
                    .is_none_or(|previous| previous == &token.token_id),
            "Stored credential does not match this profile. Cached notes were kept."
        );
        if pause.load(Ordering::Relaxed) {
            return Ok(SyncResult::Paused);
        }
        let caps = client.capabilities(origin, &token.credential)?;
        ensure!(
            expected_realm.is_none_or(|realm| realm == caps.realm_id),
            "Authenticated realm does not match this authorized run. No feed was read."
        );
        ensure!(
            profile
                .realm
                .as_ref()
                .is_none_or(|realm| realm == &caps.realm_id),
            "Server realm changed. The old mirror is intact; use a separate profile for the new realm."
        );
        self.db()?
            .execute(
                "UPDATE profile SET realm=?1, generation=?2 WHERE singleton=0",
                params![caps.realm_id, token.token_id],
            )
            .map_err(db_error)?;
        // A small page keeps response memory bounded. Ignore changes above this cycle's watermark.
        let limit = caps.limits.feed_page_maximum.min(5);
        loop {
            if pause.load(Ordering::Relaxed) {
                return Ok(SyncResult::Paused);
            }
            let before = self.status()?;
            let page = client.changes(
                origin,
                &token.credential,
                before.cursor,
                before.until,
                limit,
            )?;
            self.commit_page(&before, &page)?;
            on_commit(self.status()?);
            if !page.has_more {
                return Ok(SyncResult::Complete);
            }
        }
    }

    fn commit_page(&self, before: &Status, page: &Page) -> Result<()> {
        let invalid = || anyhow!("Change page failed integrity checks. It was not stored.");
        let cursor = page.cursor.0;
        let until = page.until.0;
        ensure!(
            before.bound
                && before.until.is_none_or(|fixed| until == fixed)
                && cursor >= before.cursor
                && until >= cursor,
            invalid()
        );
        let mut db = self.db()?;
        let tx = db.transaction().map_err(db_error)?;
        let mut last = before.cursor;
        for event in &page.events {
            let revision = event.revision.0;
            ensure!(revision > last && revision <= cursor, invalid());
            last = revision;
            let raw = event.resource.get();
            let kind = event.resource_type.key();
            match event.resource_type {
                ResourceType::Note => {
                    let note: Note = serde_json::from_str(raw).map_err(|_| invalid())?;
                    ensure!(
                        note.revision.0 == revision
                            && api::id(&note.id)
                            && note.items.iter().all(|item| api::id(&item.id)
                                && item.revision.0 > 0
                                && item.revision.0 <= revision
                                && item.position >= 0),
                        invalid()
                    );
                    let rowid = save_snapshot(&tx, kind, &note.id, revision, raw)?;
                    tx.execute("DELETE FROM note_search WHERE rowid=?1", [rowid])
                        .map_err(db_error)?;
                    if note.state == NoteState::Live {
                        let body = match note.kind {
                            Kind::Text => note.text,
                            Kind::Checklist => note
                                .items
                                .iter()
                                .filter(|item| !item.deleted)
                                .map(|item| item.text.as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                            Kind::Unsupported => String::new(),
                        };
                        tx.execute("INSERT INTO note_search(rowid, id, title, body) VALUES(?1, ?2, ?3, ?4)", params![rowid, note.id, note.title, body]).map_err(db_error)?;
                    }
                }
                ResourceType::Tag | ResourceType::Notebook => {
                    let item: Organization = serde_json::from_str(raw).map_err(|_| invalid())?;
                    ensure!(item.revision.0 == revision && api::id(&item.id), invalid());
                    save_snapshot(&tx, kind, &item.id, revision, raw)?;
                }
            }
        }
        ensure!(
            if page.has_more {
                last > before.cursor && cursor == last && cursor < until
            } else {
                cursor == until
            },
            invalid()
        );
        ensure!(tx.execute("UPDATE profile SET cursor=?1, watermark=?2, complete=?3 WHERE singleton=0 AND cursor=?4 AND watermark IS ?5 AND realm IS NOT NULL", params![cursor, page.has_more.then_some(until), !page.has_more, before.cursor, before.until]).map_err(db_error)? == 1, invalid());
        tx.commit().map_err(db_error)
    }
}
