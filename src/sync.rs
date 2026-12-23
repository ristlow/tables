//! Keeps each location in step with its own folder, such as one Dropbox or iCloud Drive carries
//! between Macs. Each table is one file there.
//!
//! The app always works from its own copy, so it opens at once and works offline. A thread
//! compares that copy with the folder and with what the two last agreed on, which tells an edit
//! here from an edit there. A table changed on both sides is kept twice.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, SystemTime};

use rune::{AppHandle, Tx};
use serde::{Deserialize, Serialize};

use crate::app::{App, Popover};
use crate::store::{self, Saved};

const EXT: &str = "table";
const FOLDER: &str = "Tables";
/// How often the folder is checked for changes from elsewhere.
const TICK: Duration = Duration::from_secs(2);
/// How long a changed folder must hold still before it's read, so half-copied files aren't.
const SETTLE: Duration = Duration::from_millis(700);
/// How long quitting waits for the last edits to reach the folder.
const FLUSH: Duration = Duration::from_secs(2);

/// What each table held, as a hash, when this Mac and the folder last agreed.
pub type Synced = BTreeMap<String, u64>;

/// The first location is always this Mac. The others have stable positions, even when offline.
pub const LOCAL: usize = 0;

#[derive(Default, Serialize, Deserialize)]
pub struct Location {
    pub name: String,
    pub dir: Option<PathBuf>,
    /// Folders on the same drive share a heading. Each keeps its own sync history.
    pub root: Option<PathBuf>,
    #[serde(default)]
    pub folded: bool,
    pub closed: bool,
    /// Hiding a location leaves its files and any ongoing sync alone.
    #[serde(default)]
    pub hidden: bool,
    /// A newly discovered drive waits for the person to open it.
    pub watching: bool,
    /// This Mac's id to the name on disk, without the extension. Two folders may both have
    /// a budget.table. Deleted tables keep their place here until they expire.
    pub files: BTreeMap<String, String>,
    pub synced: Synced,
    /// A move between drives leaves the original alone until the other drive has a copy.
    leaving: BTreeMap<String, String>,
    #[serde(skip)]
    pub trouble: Option<String>,
    #[serde(skip)]
    pub empty: bool,
}

impl Location {
    fn local() -> Self {
        Self {
            name: "On This Mac".into(),
            ..Self::default()
        }
    }

    pub fn warning(&self) -> bool {
        self.empty || self.trouble.is_some()
    }

    pub fn can_choose(&self) -> bool {
        self.root
            .as_ref()
            .is_some_and(|p| !p.ends_with("com~apple~CloudDocs"))
    }

    pub fn folder(&self) -> String {
        let Some(dir) = &self.dir else {
            return self.name.clone();
        };
        let path = self
            .root
            .as_ref()
            .and_then(|root| dir.strip_prefix(root).ok());
        path.unwrap_or(dir).to_string_lossy().into_owned()
    }

    fn id(&self, file: &str) -> Option<&str> {
        self.files
            .iter()
            .find(|(_, f)| *f == file)
            .map(|(id, _)| id.as_str())
    }

    fn free_name(&self, id: &str) -> String {
        let mut name = id.to_string();
        let mut n = 1;
        while self.id(&name).is_some()
            || self.synced.contains_key(&name)
            || self.leaving.values().any(|f| *f == name)
        {
            n += 1;
            name = format!("{id}-{n}");
        }
        name
    }
}

pub struct Link {
    pub places: Vec<Location>,
    /// A drag is still in progress over the source or between targets.
    pub dragging: bool,
    pub over: Option<String>,
    worker: Option<Sender<Msg>>,
}

impl Link {
    pub fn visible(&self) -> impl Iterator<Item = (usize, &Location)> {
        self.places.iter().enumerate().filter(|(_, p)| !p.hidden)
    }

    /// With this Mac hidden, a new table needs a choice unless only one location is shown.
    pub fn default_location(&self) -> Option<usize> {
        let mut places = self.visible();
        let (i, _) = places.next()?;
        (i == LOCAL || places.next().is_none()).then_some(i)
    }

    /// Keep drives in discovery order and their folders in the order they were added.
    pub fn groups(&self, include_hidden: bool) -> Vec<Vec<usize>> {
        let mut groups: Vec<Vec<usize>> = Vec::new();
        for (i, p) in self.places.iter().enumerate() {
            if p.hidden && !include_hidden {
                continue;
            }
            if p.root.is_some()
                && let Some(group) = groups.iter_mut().find(|g| self.places[g[0]].root == p.root)
            {
                group.push(i);
            } else {
                groups.push(vec![i]);
            }
        }
        groups
    }

    /// Omit a shared organisation in the narrow sidebar. Menus keep the full title.
    pub fn heading(&self, i: usize) -> String {
        let p = &self.places[i];
        if p.root.is_some()
            && let Some((service, rest)) = p.name.split_once(" - ")
            && let Some((org, library)) = rest.split_once(" - ")
            && !library.is_empty()
        {
            let prefix = format!("{service} - ");
            let shared = format!("{prefix}{org} - ");
            let mut others = self
                .places
                .iter()
                .filter(|q| q.root.is_some() && q.root != p.root && q.name.starts_with(&prefix))
                .peekable();
            if others.peek().is_some() && others.all(|q| q.name.starts_with(&shared)) {
                return format!("{prefix}{library}");
            }
        }
        p.name.clone()
    }

    /// A menu or Recently Deleted needs both names when a drive has several folders.
    pub fn title(&self, i: usize) -> String {
        let p = &self.places[i];
        if p.root.is_some() && self.places.iter().filter(|q| q.root == p.root).count() > 1 {
            format!("{} › {}", p.name, p.folder())
        } else {
            p.name.clone()
        }
    }
}

impl Default for Link {
    fn default() -> Self {
        Self {
            places: vec![Location::local()],
            dragging: false,
            over: None,
            worker: None,
        }
    }
}

enum Msg {
    Saved(Vec<Snapshot>),
    /// The window has applied the worker's last batch. Wait a bit if a table was busy.
    Applied(Vec<Snapshot>, bool),
    Choose(usize, PathBuf, PathBuf),
    Flush(Sender<BTreeMap<PathBuf, Synced>>),
}

#[derive(Clone)]
pub struct Snapshot {
    dir: PathBuf,
    automatic: bool,
    synced: Synced,
    held: BTreeSet<String>,
    empty: bool,
    trouble: Option<String>,
    tables: BTreeMap<String, String>,
}

/// What a round of comparing asks of the app.
pub struct Work {
    dir: PathBuf,
    empty: bool,
    synced: Synced,
    changes: Vec<Change>,
    trouble: Option<String>,
}

struct Change {
    id: String,
    /// What the app had when compared. If that has moved on, the change waits for another round.
    had: Option<String>,
    to: To,
}

enum To {
    Take(Saved),
    /// Take the folder's version, and keep this Mac's as a second table.
    KeepBoth(Saved),
    Remove,
}

type Stamp = (Option<SystemTime>, u64);

/// The worker's side: what it has seen in the folder.
#[derive(Default)]
pub struct Syncer {
    seen: BTreeMap<String, Stamp>,
    /// Files as last read, with the stamp they had. `None` for one that can't be read.
    files: BTreeMap<String, (Stamp, Option<Saved>)>,
    synced: Synced,
    trouble: Option<String>,
    empty: bool,
    /// There is more to do without waiting for a change.
    pub again: bool,
}

impl Syncer {
    /// Compares the folder with the app's tables, and writes what changed here. Returns what the
    /// app has to do, if anything. `now` skips waiting for a changed folder to hold still.
    pub fn round(&mut self, snap: &Snapshot, now: bool) -> Option<Work> {
        self.again = false;
        self.synced.clone_from(&snap.synced);
        self.empty = snap.empty;
        self.trouble.clone_from(&snap.trouble);
        let changes = match self.compare(snap, now) {
            Ok(changes) => changes,
            Err(e) => {
                self.trouble = Some(explain(&e).into());
                Vec::new()
            }
        };
        let changed = !changes.is_empty()
            || self.synced != snap.synced
            || self.trouble != snap.trouble
            || self.empty != snap.empty;
        changed.then(|| Work {
            dir: snap.dir.clone(),
            empty: self.empty,
            synced: self.synced.clone(),
            changes,
            trouble: self.trouble.clone(),
        })
    }

    fn compare(&mut self, snap: &Snapshot, now: bool) -> io::Result<Vec<Change>> {
        let found = match scan(&snap.dir) {
            // Browsing an unused drive never makes a folder. A missing drive must not be
            // recreated in its parent's place either.
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && snap.automatic
                    && snap.dir.parent().is_some_and(Path::is_dir) =>
            {
                if self.synced.is_empty() && !snap.tables.is_empty() {
                    std::fs::create_dir(&snap.dir)?;
                }
                BTreeMap::new()
            }
            result => result?,
        };
        if found != self.seen {
            self.seen = found;
            if !now {
                self.again = true;
                return Ok(Vec::new());
            }
        }
        self.read(&snap.dir);
        self.trouble = None;
        if self.files.values().any(|(_, f)| f.is_none()) {
            self.trouble = Some("Some tables can’t be read yet".into());
        }
        // An empty drive could be catching up, or someone could have emptied it in Finder.
        // Leave both sides alone until it fills back up or the person chooses what to keep.
        self.empty =
            self.files.is_empty() && self.synced.keys().any(|id| snap.tables.contains_key(id));
        if self.empty {
            return Ok(Vec::new());
        }

        let mut changes = Vec::new();
        let mut gone = Vec::new();
        let ids: BTreeSet<&String> = (snap.tables.keys())
            .chain(self.files.keys())
            .chain(self.synced.keys())
            .collect();
        for id in ids.into_iter().cloned().collect::<Vec<_>>() {
            if snap.held.contains(&id) {
                continue;
            }
            let there = match self.files.get(&id) {
                Some((_, None)) => continue,
                Some((_, Some(saved))) => Some(saved.clone()),
                None => None,
            };
            let had = snap.tables.get(&id).cloned();
            let here = had.as_deref().and_then(Saved::parse);
            if had.is_some() && here.is_none() {
                continue;
            }
            let (a, b) = (here.as_ref().map(hash), there.as_ref().map(hash));
            let base = self.synced.get(&id).copied();
            if a == b {
                match a {
                    Some(h) => self.synced.insert(id, h),
                    None => self.synced.remove(&id),
                };
                continue;
            }
            // Something changed on one side is newer than something deleted on the other.
            let ours = b == base || (b.is_none() && a != base);
            let theirs = a == base || (a.is_none() && b != base);
            match (here, there) {
                (Some(_), _) if ours => self.write(&snap.dir, &id, had.as_deref(), a)?,
                (None, _) if ours => gone.push(id),
                (_, Some(there)) if theirs => changes.push(Change {
                    id,
                    had,
                    to: To::Take(there),
                }),
                (_, None) => changes.push(Change {
                    id,
                    had,
                    to: To::Remove,
                }),
                (_, Some(there)) => changes.push(Change {
                    id,
                    had,
                    to: To::KeepBoth(there),
                }),
            }
        }
        // Write replacements before removing their predecessors.
        for id in gone {
            if self.unchanged(&snap.dir, &id) {
                std::fs::remove_file(file(&snap.dir, &id))?;
                self.seen.remove(&name(&id));
                self.files.remove(&id);
                self.synced.remove(&id);
            }
        }
        Ok(changes)
    }

    /// Reads the files whose stamps moved.
    fn read(&mut self, dir: &Path) {
        let mut files = BTreeMap::new();
        for (name, stamp) in &self.seen {
            // A file iCloud has yet to download, as macOS 13 shows it.
            if let Some(id) = name.strip_prefix('.') {
                let id = id.strip_suffix(".table.icloud").unwrap_or(id);
                files.insert(id.to_string(), (*stamp, None));
                continue;
            }
            let id = stem(name);
            let kept = self.files.remove(id);
            let entry = kept
                .filter(|(s, f)| s == stamp && f.is_some())
                .unwrap_or_else(|| {
                    let text = std::fs::read_to_string(dir.join(name)).ok();
                    // A provider's conflicted copy can keep its own filename. Simply opening
                    // a folder mustn't rename or remove any of its contents.
                    let mut saved = text.as_deref().and_then(Saved::parse);
                    if let Some(table) = &mut saved
                        && id.contains("conflicted copy")
                        && !table.title.ends_with(" (copy)")
                    {
                        table.title = copy_title(&table.title);
                    }
                    (*stamp, saved)
                });
            files.insert(id.to_string(), entry);
        }
        self.files = files;
    }

    /// Whether a file is still as it was when compared.
    fn unchanged(&mut self, dir: &Path, id: &str) -> bool {
        let same = stamp(&file(dir, id)).ok().as_ref() == self.seen.get(&name(id));
        self.again |= !same;
        same
    }

    fn write(
        &mut self,
        dir: &Path,
        id: &str,
        json: Option<&str>,
        hash: Option<u64>,
    ) -> io::Result<()> {
        let (Some(json), Some(hash)) = (json, hash) else {
            return Ok(());
        };
        if !self.unchanged(dir, id) {
            return Ok(());
        }
        let path = file(dir, id);
        write_whole(&path, json.as_bytes())?;
        let stamp = stamp(&path)?;
        self.seen.insert(name(id), stamp);
        self.files.insert(id.into(), (stamp, Saved::parse(json)));
        self.synced.insert(id.into(), hash);
        Ok(())
    }
}

fn name(id: &str) -> String {
    format!("{id}.{EXT}")
}

fn stem(name: &str) -> &str {
    name.strip_suffix(&format!(".{EXT}")).unwrap_or(name)
}

/// Swaps in a finished file, so nothing ever sees half of one.
fn write_whole(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let part = path.with_file_name(format!(".tables-{}.tmp", std::process::id()));
    std::fs::write(&part, bytes)
        .and_then(|()| std::fs::rename(&part, path))
        .inspect_err(|_| drop(std::fs::remove_file(&part)))
}

fn file(dir: &Path, id: &str) -> PathBuf {
    dir.join(name(id))
}

fn stamp(path: &Path) -> io::Result<Stamp> {
    let meta = std::fs::metadata(path)?;
    Ok((meta.modified().ok(), meta.len()))
}

/// The table files in a folder.
fn scan(dir: &Path) -> io::Result<BTreeMap<String, Stamp>> {
    let mut found = BTreeMap::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let table = match name.strip_prefix('.') {
            Some(rest) => rest.ends_with(&format!(".{EXT}.icloud")),
            None => name.ends_with(&format!(".{EXT}")),
        };
        if table && let Ok(stamp) = stamp(&entry.path()) {
            found.insert(name, stamp);
        }
    }
    Ok(found)
}

fn tidy_id(stem: &str) -> String {
    stem.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("-")
}

fn copy_title(title: &str) -> String {
    let title = if title.is_empty() { "Untitled" } else { title };
    format!("{title} (copy)")
}

/// FNV-1a over everything but the edit time. Saved between runs, so it can't be Rust's own
/// hasher, which may change.
fn hash(saved: &Saved) -> u64 {
    let mut saved = saved.clone();
    saved.modified = 0;
    saved.json().bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

fn explain(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => "Folder not found",
        io::ErrorKind::PermissionDenied => "No permission for this folder",
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => "The disk is full",
        _ => "Can’t use this folder right now",
    }
}

fn in_cloud_storage(dir: &Path) -> bool {
    dir.parent()
        .is_some_and(|p| p.ends_with("Library/CloudStorage"))
}

/// `GoogleDrive-me@example.com` as people know it.
fn service(folder: &str) -> String {
    match folder.split('-').next().unwrap_or(folder) {
        "GoogleDrive" => "Google Drive".into(),
        name => name.into(),
    }
}

/// The roots of the drives on this computer. Looking for them never creates a folder.
fn drives(home: &Path) -> Vec<(String, PathBuf)> {
    let mut found = Vec::new();
    let icloud = home.join("Library/Mobile Documents/com~apple~CloudDocs");
    if icloud.is_dir() {
        found.push(("iCloud Drive".to_string(), icloud));
    }
    let mut others: Vec<(String, PathBuf)> = std::fs::read_dir(home.join("Library/CloudStorage"))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| Some((e.file_name().into_string().ok()?, e.path())))
        .filter(|(name, path)| !name.starts_with('.') && path.is_dir())
        .collect();
    others.sort();
    let dropbox = home.join("Dropbox");
    if dropbox.is_dir() && !others.iter().any(|(n, _)| service(n) == "Dropbox") {
        others.push(("Dropbox".into(), dropbox));
    }
    found.extend(others.into_iter().map(|(folder, path)| {
        let name = service(&folder);
        // Google Drive's own files sit one level down.
        let mine = path.join("My Drive");
        let root = if name == "Google Drive" && in_cloud_storage(&path) && mine.is_dir() {
            mine
        } else {
            path
        };
        (name, root)
    }));
    found
}

/// AppKit's path control knows the provider's display name, even when the folder on
/// disk has lost all its spaces. Like other controls, it belongs on the main thread.
#[cfg(target_os = "macos")]
fn drive_title(root: &Path) -> Option<String> {
    use objc2::MainThreadMarker;
    use objc2_app_kit::NSPathControl;
    use objc2_foundation::NSURL;

    let url = NSURL::from_directory_path(root)?;
    let path = NSPathControl::new(MainThreadMarker::new()?);
    path.setURL(Some(&url));
    let item = path.pathItems().lastObject()?;
    if item.URL()?.to_file_path()? != root {
        return None;
    }
    Some(item.title().to_string())
}

#[cfg(not(target_os = "macos"))]
fn drive_title(_: &Path) -> Option<String> {
    None
}

/// One account needs only the service name. For several, use their names in Finder
/// if they tell the accounts apart. Otherwise keep the actual folder names.
fn name_accounts(drives: &mut [(String, PathBuf)], title: impl Fn(&Path) -> Option<String>) {
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for (name, root) in drives {
        let path = provider_root(root);
        if in_cloud_storage(path) {
            groups.entry(name.clone()).or_default().push((name, path));
        }
    }
    for group in groups.into_values().filter(|g| g.len() > 1) {
        let folder = |path: &Path| {
            path.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        };
        let names: Vec<_> = group
            .iter()
            .map(|(_, path)| {
                title(path)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| folder(path))
            })
            .collect();
        let distinct = names.iter().collect::<BTreeSet<_>>().len() == group.len();
        for ((name, path), shown) in group.into_iter().zip(names) {
            *name = if distinct { shown } else { folder(path) };
        }
    }
}

fn provider_root(root: &Path) -> &Path {
    if root.ends_with("My Drive") {
        root.parent().unwrap_or(root)
    } else {
        root
    }
}

/// A folder chosen for a drive must actually be on it. Picking the drive itself returns to
/// its default folder. An unused default can give way to the first folder a person picks.
fn chosen(root: &Path, picked: &Path) -> io::Result<(PathBuf, bool)> {
    let path = picked.canonicalize()?;
    let base = root.canonicalize()?;
    let relative = path
        .strip_prefix(base)
        .map_err(|_| io::ErrorKind::InvalidInput)?;
    let default = root.join(FOLDER);
    if relative.as_os_str().is_empty() {
        return Ok((default, false));
    }
    let dir = root.join(relative);
    std::fs::read_dir(&dir)?;
    let unused = match scan(&default) {
        Ok(files) => files.is_empty(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    };
    Ok((dir, unused))
}

/// Only the standard folder at the root of a drive represents the drive itself.
fn drive(dir: &Path) -> Option<&str> {
    if !dir.ends_with(FOLDER) {
        return None;
    }
    let root = dir.parent()?;
    if root.ends_with("com~apple~CloudDocs") {
        return Some("iCloud Drive");
    }
    let root = provider_root(root);
    if in_cloud_storage(root) || root.ends_with("Dropbox") {
        return root.file_name()?.to_str();
    }
    None
}

/// An older version could link any folder, including one inside a drive.
fn place(dir: &Path) -> String {
    if let Some(name) = drive(dir) {
        return service(name);
    }
    let folder = if dir.ends_with(FOLDER) {
        dir.parent()
            .filter(|p| p.file_name().is_some())
            .unwrap_or(dir)
    } else {
        dir
    };
    folder
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Starts the thread that does the reading and writing.
pub fn start(app: AppHandle<App>) {
    let (send, inbox) = channel();
    let handle = app.clone();
    app.update(move |app, _| {
        app.link.worker = Some(send);
        app.tables_saved();
    });
    std::thread::spawn(move || {
        if let Some(home) = std::env::home_dir() {
            let mut found = drives(&home);
            handle.update(move |app, _| {
                name_accounts(&mut found, drive_title);
                for (name, root) in found {
                    app.add_drive(root, name);
                }
                app.tables_saved();
            });
        }
        work(&handle, &inbox);
    });
}

fn work(app: &AppHandle<App>, inbox: &Receiver<Msg>) {
    let mut snapshots = Vec::new();
    let mut syncers = BTreeMap::<PathBuf, Syncer>::new();
    let mut applying = false;
    loop {
        let first = if applying || snapshots.is_empty() {
            inbox.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            let again = syncers.values().any(|s| s.again);
            inbox.recv_timeout(if again { SETTLE } else { TICK })
        };
        let mut wait = false;
        let mut flushed = Vec::new();
        let mut next = match first {
            Ok(msg) => Some(msg),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        while let Some(msg) = next {
            match msg {
                Msg::Saved(new) => {
                    snapshots = new;
                    wait = false;
                }
                Msg::Applied(new, deferred) => {
                    snapshots = new;
                    applying = false;
                    wait = deferred;
                }
                Msg::Choose(i, root, picked) => {
                    let result = chosen(&root, &picked);
                    app.update(move |app, tx| match result {
                        Ok((dir, unused)) => app.add_folder(i, dir, unused, tx),
                        Err(e) => {
                            let name = &app.link.places[i].name;
                            let why = if e.kind() == io::ErrorKind::InvalidInput {
                                format!("Choose a folder in {name}")
                            } else {
                                explain(&e).into()
                            };
                            rune::MessageDialog::new(why).show();
                        }
                    });
                }
                Msg::Flush(done) => flushed.push(done),
            }
            next = inbox.try_recv().ok();
        }
        // A save already in flight doesn't know about the files we just wrote. Comparing it
        // now could take our own new file for an edit elsewhere and undo a quick deletion.
        if (applying || wait) && flushed.is_empty() {
            continue;
        }
        let mut changes = Vec::new();
        for snap in &mut snapshots {
            if applying && let Some(syncer) = syncers.get(&snap.dir) {
                // At quit the window waits for us, so use the worker's latest comparison.
                snap.synced.clone_from(&syncer.synced);
            }
            let syncer = syncers.entry(snap.dir.clone()).or_default();
            if let Some(work) = syncer.round(snap, !flushed.is_empty()) {
                changes.push(work);
            }
        }
        if !flushed.is_empty() {
            // The window can't take updates while quitting. Return the writes that reached
            // disk, including those from an update still waiting in the window's queue.
            for done in flushed {
                let saved = syncers
                    .iter()
                    .map(|(dir, s)| (dir.clone(), s.synced.clone()))
                    .collect();
                done.send(saved).ok();
            }
        } else if !changes.is_empty() {
            applying = true;
            snapshots.clear();
            app.update(move |app, tx| app.absorb(changes, tx));
        }
    }
}

impl App {
    /// Where a table belongs, including while it waits in Recently Deleted.
    pub fn location(&self, id: &str) -> usize {
        self.link
            .places
            .iter()
            .position(|p| p.files.contains_key(id))
            .unwrap_or(LOCAL)
    }

    pub fn add_location(&mut self, dir: PathBuf, name: String, watch: bool) -> usize {
        if let Some(i) = self
            .link
            .places
            .iter()
            .position(|p| p.dir.as_ref() == Some(&dir))
        {
            // A second account on the same service can change the name to show.
            self.link.places[i].name = name;
            return i;
        }
        self.link.places.push(Location {
            name,
            dir: Some(dir),
            watching: watch,
            closed: !watch,
            ..Location::default()
        });
        self.link.places.len() - 1
    }

    pub fn add_drive(&mut self, root: PathBuf, name: String) {
        if self.link.places[LOCAL].warning() {
            return;
        }
        let mut known = false;
        for p in &mut self.link.places {
            if p.root.as_ref() == Some(&root) {
                p.name.clone_from(&name);
                known = true;
            }
        }
        if !known {
            let i = self.add_location(root.join(FOLDER), name, false);
            self.link.places[i].root = Some(root);
        }
    }

    pub fn choose_folder(&self, i: usize, tx: &mut Tx) {
        let p = &self.link.places[i];
        let Some(root) = p.root.clone().filter(|_| p.can_choose()) else {
            return;
        };
        let options = rune::FileDialogOptions {
            title: format!("Choose a folder in {}", p.name),
            directory: Some(root.clone()),
            confirm_label: Some("Choose Folder".into()),
            ..Default::default()
        };
        tx.open_folder(options, move |s: &mut Self, picked, _| {
            if let Ok(Some(dir)) = picked
                && let Some(worker) = &s.link.worker
            {
                worker.send(Msg::Choose(i, root, dir)).ok();
            }
        });
    }

    pub fn add_folder(&mut self, i: usize, dir: PathBuf, unused: bool, tx: &mut Tx) {
        let p = &self.link.places[i];
        let Some(root) = p.root.clone().filter(|_| p.can_choose()) else {
            return;
        };
        let name = p.name.clone();
        let existing = self
            .link
            .places
            .iter()
            .position(|p| p.dir.as_ref() == Some(&dir));
        let j = if let Some(j) = existing {
            j
        } else if unused
            && p.dir.as_ref() == Some(&root.join(FOLDER))
            && p.files.is_empty()
            && p.synced.is_empty()
            && p.leaving.is_empty()
            && !p.warning()
            && self.link.places.iter().filter(|q| q.root == p.root).count() == 1
        {
            self.link.places[i].dir = Some(dir);
            i
        } else {
            self.add_location(dir, name.clone(), true)
        };
        let folder = &mut self.link.places[j];
        folder.name = name;
        folder.root = Some(root);
        folder.watching = true;
        self.showing_deleted = false;
        self.search.clear();
        self.reveal_location(j);
        self.show_visible(tx);
        self.tables_saved();
        tx.scroll_into_view(format!("place-{j}"));
        tx.instant();
    }

    pub fn load_link(&mut self) {
        match store::locations(&self.prefs) {
            Err(why) => {
                // We don't know which tables were hidden. Leave the original settings intact.
                self.link.places[LOCAL].trouble = Some(why.into());
                return;
            }
            Ok(Some(places)) => self.link.places = places,
            Ok(None) => {
                // The old app kept one folder. Only tables known to have reached it belong there.
                let (Some(dir), synced) = store::load_link(&self.prefs) else {
                    return;
                };
                let name = place(&dir);
                let i = self.add_location(dir, name, true);
                let p = &mut self.link.places[i];
                p.files = synced.keys().map(|id| (id.clone(), id.clone())).collect();
                p.synced = synced;
                self.save_places();
            }
        }
        let known: BTreeSet<_> = self
            .docs
            .iter()
            .map(|d| &d.id)
            .chain(self.deleted.iter().map(|d| &d.doc.id))
            .collect();
        let listed = self.prefs.get::<String>(store::IDS).unwrap_or_default();
        for place in &mut self.link.places {
            place.files.retain(|id, file| {
                if known.contains(id) {
                    return true;
                }
                // Still listed but unreadable here. Take the folder's copy on the next scan.
                let damaged = listed.split_whitespace().any(|entry| entry == id);
                if damaged {
                    place.synced.remove(file);
                }
                damaged
            });
        }
    }

    pub fn toggle_place(&mut self, i: usize) {
        self.swipe.close();
        let p = &mut self.link.places[i];
        p.closed = !p.closed;
        if !p.closed && i != LOCAL && !p.watching {
            p.watching = true;
            self.tables_saved();
        }
        self.save_places();
    }

    pub fn fold_drive(&mut self, i: usize) {
        self.swipe.close();
        let folded = !self.link.places[i].folded;
        self.set_folded(i, folded);
        self.save_places();
    }

    fn set_folded(&mut self, i: usize, folded: bool) {
        if let Some(root) = self.link.places[i].root.clone() {
            for p in &mut self.link.places {
                if p.root.as_ref() == Some(&root) {
                    p.folded = folded;
                }
            }
        }
    }

    pub fn toggle_visibility(&mut self, places: &[usize], tx: &mut Tx) {
        let i = places[0];
        let show = self.link.places[i].hidden;
        if !show && self.link.visible().all(|(j, _)| places.contains(&j)) {
            return;
        }
        self.swipe.close();
        self.settle(tx);
        self.popover = None;
        for &j in places {
            self.link.places[j].hidden = !show;
        }
        if show {
            self.set_folded(i, false);
        }
        self.save_places();
        if show {
            self.showing_deleted = false;
            self.search.clear();
            tx.scroll_into_view(format!("place-{i}"));
        }
        self.show_visible(tx);
        tx.instant();
    }

    fn reveal_location(&mut self, i: usize) {
        self.set_folded(i, false);
        self.link.places[i].hidden = false;
        self.link.places[i].closed = false;
        self.save_places();
    }

    pub fn reveal_doc(&mut self, id: &str, tx: &mut Tx) {
        self.reveal_location(self.location(id));
        if !self.showing_deleted {
            self.search.clear();
            tx.scroll_into_view(format!("table-{id}"));
        }
    }

    pub fn save_places(&mut self) {
        if !self.link.places[LOCAL].warning() {
            store::save_locations(&mut self.prefs, &self.link.places);
        }
    }

    pub fn tables_saved(&self) {
        if let Some(worker) = &self.link.worker {
            worker.send(Msg::Saved(self.snapshots())).ok();
        }
    }

    fn snapshots(&self) -> Vec<Snapshot> {
        if !self.link.places.iter().any(|p| p.watching) {
            return Vec::new();
        }
        let mut saved = store::raw(&self.prefs, &self.docs);
        self.link
            .places
            .iter()
            .filter(|p| p.watching)
            .filter_map(|p| {
                let tables = p
                    .files
                    .iter()
                    .filter_map(|(id, name)| Some((name.clone(), saved.remove(id)?)))
                    .collect();
                let dir = p.dir.as_ref()?;
                Some(Snapshot {
                    automatic: dir.ends_with(FOLDER) && dir.parent() == p.root.as_deref(),
                    dir: dir.clone(),
                    synced: p.synced.clone(),
                    tables,
                    held: p.leaving.values().cloned().collect(),
                    trouble: p.trouble.clone(),
                    empty: p.empty,
                })
            })
            .collect()
    }

    /// Waits, briefly, for edits to reach the folders before quitting.
    pub fn flush(&mut self) {
        if let Some(worker) = &self.link.worker {
            self.tables_saved();
            let (done, wait) = channel();
            if worker.send(Msg::Flush(done)).is_ok()
                && let Ok(mut saved) = wait.recv_timeout(FLUSH)
            {
                for p in &mut self.link.places {
                    if let Some(history) = p.dir.as_ref().and_then(|dir| saved.remove(dir)) {
                        p.synced = history;
                    }
                }
                self.save_places();
            }
        }
    }

    /// Assigns a table to one place. Another drive can already have a file with its name.
    pub fn put_in(&mut self, id: &str, to: usize) {
        let from = self.location(id);
        if from == to {
            return;
        }
        if let Some(name) = self.link.places[from].files.remove(id)
            && to != LOCAL
        {
            self.link.places[from].leaving.insert(id.into(), name);
        }
        if to == LOCAL {
            self.release(id);
        } else {
            let p = &mut self.link.places[to];
            let name = p.leaving.remove(id).unwrap_or_else(|| p.free_name(id));
            p.files.insert(id.into(), name);
            p.watching = true;
        }
    }

    fn release(&mut self, id: &str) {
        for p in &mut self.link.places {
            p.leaving.remove(id);
        }
    }

    /// Keep a deleted table's location, but don't claim a filename we never synced.
    /// The folder may already have an unrelated file by that name.
    pub fn remember_deletion(&mut self, id: &str) {
        self.release(id);
        let i = self.location(id);
        let p = &self.link.places[i];
        if let Some(name) = p.files.get(id)
            && !p.synced.contains_key(name)
        {
            let unused = p.free_name(&self.new_id());
            self.link.places[i].files.insert(id.into(), unused);
        }
        self.save_places();
    }

    /// The folder has unexpectedly emptied. Either keep our copies for 30 days or send them back.
    pub fn resolve_empty(&mut self, i: usize, restore: bool, tx: &mut Tx) {
        if !self.link.places[i].empty {
            return;
        }
        self.settle(tx);
        // A table created while paused was never one of the files that disappeared.
        if !restore {
            let p = &self.link.places[i];
            let gone: Vec<_> = p
                .files
                .iter()
                .filter(|(_, file)| p.synced.contains_key(*file))
                .map(|(id, _)| id.clone())
                .collect();
            for id in gone {
                if let Some(k) = self.docs.iter().position(|d| d.id == id)
                    && !self.remove_doc(k, tx)
                {
                    return;
                }
            }
        }
        self.link.places[i].empty = false;
        self.link.places[i].synced.clear();
        self.save_places();
        self.tables_saved();
        tx.instant();
    }

    /// Takes in a batch from the worker. A local edit or move made in the meantime wins
    /// another comparison, and a table with a half-typed cell never closes under the person.
    fn absorb(&mut self, batch: Vec<Work>, tx: &mut Tx) {
        let saved = store::raw(&self.prefs, &self.docs);
        let mut changed = false;
        let mut deferred = false;
        for work in batch {
            let Some(i) = (self.link.places.iter()).position(|p| p.dir.as_ref() == Some(&work.dir))
            else {
                continue;
            };
            let mut synced = work.synced;
            for change in work.changes {
                if self.apply_change(i, change, &saved, &mut synced, tx) {
                    changed = true;
                } else {
                    deferred = true;
                }
            }
            let p = &mut self.link.places[i];
            p.synced = synced;
            p.empty = work.empty;
            p.trouble = work.trouble;
            if !p.empty && p.trouble.is_none() && self.popover == Some(Popover::Sync(i)) {
                self.popover = None;
            }
        }
        if changed {
            if !self.docs.is_empty() {
                let open = self.doc().id.clone();
                (self.docs).sort_by_key(|d| std::cmp::Reverse(d.modified));
                self.open = self.docs.iter().position(|d| d.id == open).unwrap_or(0);
                self.show_visible(tx);
            }
            store::save_ids(&mut self.prefs, &self.docs);
        }
        self.finish_moves(&saved);
        self.save_places();
        if let Some(worker) = &self.link.worker {
            worker.send(Msg::Applied(self.snapshots(), deferred)).ok();
        }
        tx.instant();
    }

    fn apply_change(
        &mut self,
        i: usize,
        change: Change,
        saved: &BTreeMap<String, String>,
        synced: &mut Synced,
        tx: &mut Tx,
    ) -> bool {
        let name = change.id;
        let p = &self.link.places[i];
        if p.leaving.values().any(|f| *f == name) {
            return false;
        }
        let mut id = match p.id(&name) {
            Some(id) => id.to_string(),
            None if change.had.is_some() => return false,
            None if self.has_id(&name) || tidy_id(&name) != name => self.new_id(),
            None => name.clone(),
        };
        let busy = self.docs.get(self.open).is_some_and(|d| d.id == id)
            && (self.editing.is_some() || self.is_renaming());
        let stale = self.is_unsaved(&id) || saved.get(&id) != change.had.as_ref();
        if stale || (busy && matches!(change.to, To::Remove)) {
            return false;
        }
        let there = match change.to {
            To::Remove => {
                if let Some(k) = self.docs.iter().position(|d| d.id == id)
                    && !self.remove_doc(k, tx)
                {
                    return false;
                }
                synced.remove(&name);
                return true;
            }
            To::Take(there) => there,
            To::KeepBoth(there) if !synced.contains_key(&name) => {
                // A move into a folder we hadn't read yet met a different table of the same
                // name. The moved one keeps its identity and selection.
                let p = &mut self.link.places[i];
                let free = p.free_name(&id);
                p.files.insert(id, free);
                id = self.new_id();
                there
            }
            To::KeepBoth(there) => {
                if let Some(d) = self.docs.iter().find(|d| d.id == id) {
                    let (title, sheet) = (copy_title(&d.title), d.sheet.clone());
                    self.add_doc(&title, sheet);
                    let copy = self.docs[0].id.clone();
                    self.put_in(&copy, i);
                    store::save(&mut self.prefs, &self.docs[0]);
                }
                there
            }
        };
        self.link.places[i].files.insert(id.clone(), name.clone());
        synced.insert(name, hash(&there));
        self.take(&id, there);
        true
    }

    /// The next comparison can remove the original once the destination has this very edit.
    fn finish_moves(&mut self, saved: &BTreeMap<String, String>) {
        let mut ready = Vec::new();
        for p in &self.link.places {
            for id in p.leaving.keys() {
                let to = &self.link.places[self.location(id)];
                if to.empty || to.trouble.is_some() {
                    continue;
                }
                let there = to.files.get(id).and_then(|name| to.synced.get(name));
                if let Some(h) = there
                    && let Some(here) = saved.get(id).and_then(|s| Saved::parse(s))
                    && hash(&here) == *h
                {
                    ready.push(id.clone());
                }
            }
        }
        for id in ready {
            self.release(&id);
        }
    }
}

#[cfg(test)]
mod tests {
    use rune::prefs::Prefs;

    use super::*;
    use crate::engine::{Pos, Sheet};
    use crate::store::Doc;

    /// One computer: its app and its worker, run by hand.
    struct Mac {
        app: App,
        syncers: BTreeMap<PathBuf, Syncer>,
        tx: Tx,
    }

    struct Shared(PathBuf);

    impl Shared {
        fn new(test: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("tables-{test}-{}", std::process::id()));
            std::fs::remove_dir_all(&dir).ok();
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn files(&self) -> Vec<String> {
            scan(&self.0).unwrap().into_keys().collect()
        }
    }

    impl Drop for Shared {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    impl Mac {
        fn new() -> Self {
            Self {
                app: App::with(Prefs::memory()),
                syncers: BTreeMap::new(),
                tx: Tx::default(),
            }
        }

        fn joined(shared: &Shared) -> Self {
            let mut mac = Self::new();
            let i = mac.join(&shared.0);
            if shared.files().is_empty() {
                for id in ["budget", "books", "trip", "mortgage"] {
                    mac.app.put_in(id, i);
                }
            } else {
                mac.app.docs.clear();
                store::save_ids(&mut mac.app.prefs, &[]);
            }
            mac.app.save_places();
            mac.sync();
            mac
        }

        fn join(&mut self, dir: &Path) -> usize {
            let i = self.app.add_location(dir.into(), place(dir), true);
            self.app.save_places();
            i
        }

        /// Quit with the worker running, leaving its updates queued in the window.
        fn quit(&mut self, before: impl FnOnce(&mut Self)) {
            let app = crate::build(|| App::with(Prefs::memory()));
            let handle = app.handle();
            let (send, inbox) = channel();
            let worker = std::thread::spawn(move || work(&handle, &inbox));
            self.app.link.worker = Some(send);
            before(self);
            self.app.flush();
            self.app.link.worker = None;
            worker.join().unwrap();
        }

        fn restart(&mut self) {
            let prefs = std::mem::replace(&mut self.app.prefs, Prefs::memory());
            self.app = App::with(prefs);
            self.syncers.clear();
        }

        fn round(&mut self) {
            let mut batch = Vec::new();
            for snap in self.app.snapshots() {
                let syncer = self.syncers.entry(snap.dir.clone()).or_default();
                if let Some(work) = syncer.round(&snap, false) {
                    batch.push(work);
                }
            }
            if !batch.is_empty() {
                self.app.absorb(batch, &mut self.tx);
            }
        }

        fn sync(&mut self) {
            self.app.save();
            for _ in 0..4 {
                self.round();
            }
        }

        fn set(&mut self, id: &str, cell: &str) {
            let i = self.app.docs.iter().position(|d| d.id == id).unwrap();
            self.app
                .change_at(i, &mut self.tx, |s| s.enter(Pos::new(20, 0), cell));
        }

        fn doc(&self, id: &str) -> Option<&Doc> {
            self.app.docs.iter().find(|d| d.id == id)
        }

        fn cell(&self, id: &str) -> &str {
            self.doc(id).unwrap().sheet.input(Pos::new(20, 0))
        }

        fn delete(&mut self, id: &str) {
            self.app.delete_doc(id, &mut self.tx);
        }
    }

    #[test]
    fn edits_new_tables_and_deletions_travel_both_ways() {
        let shared = Shared::new("travel");
        let (mut a, mut b) = (Mac::joined(&shared), Mac::joined(&shared));
        assert_eq!((a.app.docs.len(), b.app.docs.len()), (4, 4));

        a.set("books", "from a");
        b.set("trip", "from b");
        a.app.new_in(1, "Fresh", Sheet::default(), &mut a.tx);
        let fresh = a.app.doc().id.clone();
        a.sync();
        b.sync();
        a.sync();
        assert_eq!((b.cell("books"), a.cell("trip")), ("from a", "from b"));
        assert_eq!(b.doc(&fresh).unwrap().title, "Fresh");

        b.delete("mortgage");
        b.sync();
        a.sync();
        assert!(a.doc("mortgage").is_none());
        assert_eq!(a.app.docs.len(), 4);
        assert_eq!(shared.files().len(), 4);
    }

    #[test]
    fn a_table_changed_on_both_is_kept_twice_even_after_a_restart() {
        let shared = Shared::new("both");
        let (mut a, mut b) = (Mac::joined(&shared), Mac::joined(&shared));
        a.set("trip", "a's");
        b.set("trip", "b's");
        a.sync();
        b.app.save();
        b.restart();
        b.sync();
        a.sync();
        for mac in [&a, &b] {
            assert_eq!(mac.cell("trip"), "a's");
            let copy = mac.app.docs.iter().find(|d| d.title.ends_with("(copy)"));
            assert_eq!(mac.cell(&copy.unwrap().id), "b's");
            assert_eq!(mac.app.docs.len(), 5);
        }
    }

    #[test]
    fn a_deletion_queued_during_the_first_write_survives_quitting() {
        let shared = Shared::new("delete-during-write");
        let mut mac = Mac::new();
        let i = mac.join(&shared.0);
        mac.app.put_in("trip", i);
        mac.quit(|mac| {
            mac.app.tables_saved();
            let start = std::time::Instant::now();
            while !file(&shared.0, "trip").exists() {
                assert!(start.elapsed() < FLUSH);
                std::thread::sleep(Duration::from_millis(1));
            }
            mac.delete("trip");
        });
        assert!(shared.files().is_empty());
    }

    #[test]
    fn an_edit_outlives_a_deletion_elsewhere() {
        let shared = Shared::new("outlive");
        let (mut a, mut b) = (Mac::joined(&shared), Mac::joined(&shared));
        a.delete("trip");
        b.set("trip", "wanted");
        a.sync();
        b.sync();
        a.sync();
        assert_eq!(a.cell("trip"), "wanted");
        assert!(a.app.deleted.is_empty());
        #[cfg(unix)]
        assert!(
            crate::agent::call(
                &mut a.app,
                "restore_table",
                serde_json::json!({"table": "trip"}),
                &mut a.tx
            )
            .is_err()
        );

        a.set("books", "wanted");
        b.delete("books");
        a.sync();
        b.sync();
        assert_eq!(b.cell("books"), "wanted");
    }

    #[test]
    fn a_missing_or_emptied_folder_deletes_nothing() {
        let shared = Shared::new("missing");
        let mut a = Mac::joined(&shared);
        let away = shared.0.with_extension("away");
        std::fs::rename(&shared.0, &away).unwrap();
        a.set("trip", "offline");
        a.sync();
        assert_eq!(a.app.docs.len(), 4);
        assert_eq!(
            a.app.link.places[1].trouble.as_deref(),
            Some("Folder not found")
        );
        assert!(!shared.0.exists());

        std::fs::rename(&away, &shared.0).unwrap();
        a.sync();
        assert_eq!(a.app.link.places[1].trouble, None);
        assert_eq!(Mac::joined(&shared).cell("trip"), "offline");

        for name in shared.files() {
            std::fs::remove_file(shared.0.join(name)).unwrap();
        }
        a.sync();
        assert!(a.app.link.places[1].empty);
        assert!(shared.files().is_empty());
        a.restart();
        a.sync();
        assert!(a.app.link.places[1].empty);
        a.app.resolve_empty(1, true, &mut a.tx);
        a.sync();
        assert_eq!((a.app.docs.len(), shared.files().len()), (4, 4));
    }

    #[test]
    fn opening_an_existing_folder_leaves_local_tables_alone() {
        let shared = Shared::new("samples");
        let mut a = Mac::joined(&shared);
        a.delete("trip");
        a.set("budget", "mine");
        a.sync();
        let mut b = Mac::new();
        b.set("books", "kept");
        b.app.save();
        let i = b.join(&shared.0);
        b.sync();
        a.sync();
        assert_eq!(b.cell("books"), "kept");
        assert_eq!(b.app.location("books"), LOCAL);
        assert_eq!(b.app.docs.len(), 7);
        let budget = b.app.link.places[i].id("budget").unwrap().to_string();
        assert_ne!(budget, "budget");
        assert_eq!(b.cell(&budget), "mine");
        b.restart();
        b.set(&budget, "just in the folder");
        b.sync();
        a.sync();
        assert_eq!(a.cell("budget"), "just in the folder");
        assert_eq!(b.cell("budget"), "");
        assert_eq!(a.app.docs.len(), 3);
    }

    #[test]
    fn a_services_conflicted_copy_becomes_a_table_and_a_broken_file_is_left_alone() {
        let shared = Shared::new("stray");
        let (mut a, mut b) = (Mac::joined(&shared), Mac::joined(&shared));
        std::fs::copy(
            file(&shared.0, "trip"),
            shared
                .0
                .join("trip (Adam's conflicted copy 2026-12-22).table"),
        )
        .unwrap();
        let books = file(&shared.0, "books");
        std::fs::write(&books, "{\"title\": \"Rea").unwrap();
        std::fs::write(shared.0.join("notes.json"), "{}").unwrap();
        a.set("books", "newer");
        a.sync();
        b.sync();
        for mac in [&a, &b] {
            let copies = (mac.app.docs.iter()).filter(|d| d.title == "Lisbon in April (copy)");
            assert_eq!(copies.count(), 1);
            assert_eq!(mac.app.docs.len(), 5);
            assert!(mac.app.link.places[1].trouble.is_some());
        }
        assert!(std::fs::read_to_string(&books).unwrap().ends_with("Rea"));
        assert!(shared.0.join("notes.json").exists());
        assert!(
            shared
                .0
                .join("trip (Adam's conflicted copy 2026-12-22).table")
                .exists()
        );
    }

    #[test]
    fn a_change_waits_for_edits_not_yet_saved_and_never_closes_a_cell() {
        let shared = Shared::new("typing");
        let (mut a, mut b) = (Mac::joined(&shared), Mac::joined(&shared));
        let open = b.app.doc().id.clone();
        b.app
            .begin_edit(crate::edit::Place::Cell, Some("half"), &mut b.tx);
        a.set(&open, "from a");
        a.sync();
        b.sync();
        assert_eq!(b.cell(&open), "from a");
        assert!(b.app.editing.is_some());
        assert_eq!(b.app.input.text, "half");

        a.delete(&open);
        a.sync();
        b.sync();
        assert!(b.app.editing.is_some());
        b.app.commit(&mut b.tx);
        b.sync();
        a.sync();
        assert_eq!(a.cell(&open), "from a");
    }

    #[test]
    fn two_onedrive_libraries_have_distinct_headings_and_keep_their_own_paths() {
        let home = Shared::new("onedrive");
        let storage = home.0.join("Library/CloudStorage");
        let first = storage.join("OneDrive-A");
        let second = storage.join("OneDrive-B");
        std::fs::create_dir_all(&first).unwrap();
        let mut found = drives(&home.0);
        name_accounts(&mut found, |_| panic!("A single account needs no lookup"));
        assert_eq!(found, [("OneDrive".into(), first.clone())]);
        std::fs::create_dir_all(&second).unwrap();
        let mut found = drives(&home.0);
        let a = "OneDrive - Example university - Anna Sofie Øster - Project 3";
        let b = "OneDrive - Example university - Leo Vega - ST1-Project";
        name_accounts(&mut found, |path| {
            Some(if path == first { a } else { b }.into())
        });
        assert_eq!(found, [(a.into(), first), (b.into(), second)]);
        let mut mac = Mac::new();
        for (name, root) in found {
            mac.app.add_drive(root, name);
        }
        let link = &mut mac.app.link;
        assert_eq!(link.heading(1), "OneDrive - Anna Sofie Øster - Project 3");
        assert_eq!(link.heading(2), "OneDrive - Leo Vega - ST1-Project");
        assert_eq!(link.title(1), a);
        assert_eq!(link.title(2), b);
        link.places[2].name = "OneDrive - Another university - iPhone".into();
        assert_eq!(link.heading(1), a);
    }

    #[test]
    fn missing_or_identical_titles_use_the_exact_folder_names() {
        let home = Shared::new("accounts");
        let storage = home.0.join("Library/CloudStorage");
        let a = "OneDrive-iPhone15-NASAResearch";
        let b = "OneDrive-team-North1@example.com";
        let one = storage.join(a);
        let two = storage.join(b);
        std::fs::create_dir_all(&one).unwrap();
        std::fs::create_dir_all(&two).unwrap();
        for title in [None, Some(" "), Some("OneDrive")] {
            let mut found = drives(&home.0);
            name_accounts(&mut found, |_| title.map(String::from));
            assert_eq!(found, [(a.into(), one.clone()), (b.into(), two.clone())]);
        }
    }

    #[test]
    fn the_provider_names_google_drive_but_the_tables_go_in_my_drive() {
        let home = Shared::new("google");
        let storage = home.0.join("Library/CloudStorage");
        let a = storage.join("GoogleDrive-A");
        let b = storage.join("GoogleDrive-B");
        for root in [&a, &b] {
            std::fs::create_dir_all(root.join("My Drive")).unwrap();
        }
        let mut found = drives(&home.0);
        name_accounts(&mut found, |path| {
            assert!(path == a || path == b);
            (path == a).then(|| "Google Drive (iPhone15)".into())
        });
        assert_eq!(
            found,
            [
                ("Google Drive (iPhone15)".into(), a.join("My Drive")),
                ("GoogleDrive-B".into(), b.join("My Drive")),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_recovers_the_last_visible_table_in_its_original_folder_after_restart() {
        use crate::agent::call;
        use serde_json::json;

        let cloud = Shared::new("agent-recover");
        let mut a = Mac::new();
        let i = a.join(&cloud.0);
        a.app.transfer("trip", i, false, &mut a.tx);
        a.app.toggle_visibility(&[LOCAL], &mut a.tx);
        a.sync();
        a.set("trip", "latest edit");
        let args = json!({"table": "trip"});
        let deleted = call(&mut a.app, "delete_table", args.clone(), &mut a.tx).unwrap();
        assert_eq!(deleted["location_id"], i);
        assert!(!a.app.has_table());
        a.sync();
        assert!(cloud.files().is_empty());
        a.restart();
        let list = call(&mut a.app, "list_deleted_tables", json!({}), &mut a.tx).unwrap();
        assert_eq!(list["tables"], json!([deleted]));
        let restored = call(&mut a.app, "restore_table", args, &mut a.tx).unwrap();
        assert_eq!(restored["location_id"], i);
        assert_eq!(a.app.doc().id, "trip");
        a.sync();
        a.restart();
        assert!(a.app.link.places[LOCAL].hidden);
        assert_eq!(a.app.location("trip"), i);
        assert_eq!(a.cell("trip"), "latest edit");
        assert!(a.app.deleted.is_empty());
        assert_eq!(cloud.files(), ["trip.table"]);
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_locations_never_expose_hidden_tables_to_agents() {
        let mut mac = Mac::new();
        mac.app.prefs.set("locations", "broken").unwrap();
        mac.restart();
        mac.app
            .add_drive("Example/Dropbox".into(), "Dropbox".into());
        mac.app.save_places();
        assert_eq!(
            mac.app.prefs.get::<String>("locations").as_deref(),
            Some("broken")
        );
        assert!(mac.app.link.places[LOCAL].warning());
        for tool in ["list_tables", "list_deleted_tables", "read_table"] {
            assert!(
                crate::agent::call(
                    &mut mac.app,
                    tool,
                    serde_json::json!({"table":"trip"}),
                    &mut mac.tx
                )
                .is_err()
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn an_agent_uses_the_only_visible_drive_and_respects_paused_sync() {
        use crate::agent::call;
        use serde_json::json;

        let cloud = Shared::new("agent-drive");
        let mut mac = Mac::new();
        mac.app.add_drive(cloud.0.clone(), "iCloud Drive".into());
        mac.app.toggle_visibility(&[LOCAL], &mut mac.tx);
        let dir = cloud.0.join(FOLDER);
        let list = call(&mut mac.app, "list_tables", json!({}), &mut mac.tx).unwrap();
        assert_eq!(list["tables"], json!([]));
        mac.sync();
        assert!(!dir.exists());

        let args = json!({"title": "Trip", "rows": [["Train"]]});
        let made = call(&mut mac.app, "create_table", args, &mut mac.tx).unwrap();
        let id = made["id"].as_str().unwrap();
        mac.app.put_in("books", 1);
        mac.delete("books");
        mac.sync();
        assert_eq!(scan(&dir).unwrap().len(), 1);
        mac.restart();
        assert_eq!(mac.app.location(id), 1);
        assert!(mac.app.link.places[LOCAL].hidden);
        std::fs::remove_file(file(&dir, id)).unwrap();
        mac.sync();
        let args = json!({"table": id, "start": "B1", "rows": [[15]]});
        let edit = call(&mut mac.app, "write_cells", args, &mut mac.tx).unwrap();
        assert_eq!(edit["sync_paused"], true);
        for (tool, table) in [("delete_table", id), ("restore_table", "books")] {
            let args = json!({"table": table});
            let error = call(&mut mac.app, tool, args, &mut mac.tx).unwrap_err();
            assert!(error.contains("warning"));
        }
        mac.sync();
        assert!(mac.app.link.places[1].empty);
        assert!(scan(&dir).unwrap().is_empty());
    }

    #[test]
    fn looking_at_a_drive_defers_creating_the_tables_folder_until_the_first_write() {
        let home = Shared::new("pick");
        let cloud = home.0.join("Library/Mobile Documents/com~apple~CloudDocs");
        let google = home
            .0
            .join("Library/CloudStorage/GoogleDrive-t@x.com/My Drive");
        std::fs::create_dir_all(&cloud).unwrap();
        std::fs::create_dir_all(&google).unwrap();
        let mut mac = Mac::new();
        for (name, root) in drives(&home.0) {
            mac.app.add_drive(root, name);
        }
        let dir = cloud.join(FOLDER);
        let places = &mac.app.link.places;
        assert_eq!(places.len(), 3);
        assert_eq!(places[1].dir.as_ref(), Some(&dir));
        assert_eq!(places[2].dir, Some(google.join(FOLDER)));
        assert!(!places[LOCAL].can_choose());
        assert!(!places[1].can_choose());
        assert!(places[2].can_choose());
        mac.app.toggle_place(1);
        mac.sync();
        assert!(!dir.exists());
        mac.app.transfer("budget", 1, false, &mut mac.tx);
        mac.sync();
        assert_eq!(scan(&dir).unwrap().len(), 1);
        assert!(!google.join(FOLDER).exists());
        let at = |p: &str| place(Path::new(p));
        assert_eq!(
            at("/Users/t/Library/CloudStorage/GoogleDrive-t@x.com/My Drive/Tables"),
            "Google Drive"
        );
        assert_eq!(
            at("/Users/t/Library/Mobile Documents/com~apple~CloudDocs/Tables"),
            "iCloud Drive"
        );
        assert_eq!(at("/Users/t/Dropbox (Work)/Tables"), "Dropbox (Work)");
        assert_eq!(
            at("/Users/t/Library/Mobile Documents/com~apple~CloudDocs/Work/Tables"),
            "Work"
        );
    }

    #[test]
    fn both_choices_keep_a_new_table_made_while_sync_is_paused() {
        for restore in [false, true] {
            let cloud = Shared::new("while-paused");
            let mut a = Mac::new();
            let i = a.join(&cloud.0);
            a.app.transfer("trip", i, false, &mut a.tx);
            a.sync();
            std::fs::remove_file(file(&cloud.0, "trip")).unwrap();
            a.sync();
            a.app.new_in(i, "New", Sheet::default(), &mut a.tx);
            let new = a.app.doc().id.clone();
            a.set(&new, "written offline");
            a.sync();
            a.restart();
            a.sync();
            assert!(a.app.link.places[i].empty);
            assert!(cloud.files().is_empty());
            a.app.resolve_empty(i, restore, &mut a.tx);
            a.sync();
            assert_eq!(file(&cloud.0, "trip").exists(), restore);
            assert!(file(&cloud.0, &new).exists());
            assert_eq!(a.cell(&new), "written offline");
        }
    }

    #[test]
    fn a_deleted_tables_folder_only_returns_if_asked() {
        let drive = Shared::new("gone");
        let dir = drive.0.join(FOLDER);
        let mut mac = Mac::new();
        mac.app.add_drive(drive.0.clone(), "Dropbox".into());
        mac.app.transfer("trip", 1, false, &mut mac.tx);
        // The first file was written while quitting, before the window took the update.
        mac.quit(|_| {});
        assert!(file(&dir, "trip").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        mac.restart();
        mac.sync();
        assert!(mac.app.link.places[1].empty);
        assert!(!dir.exists());
        mac.app.resolve_empty(1, true, &mut mac.tx);
        mac.sync();
        assert!(file(&dir, "trip").exists());
        std::fs::remove_dir_all(&dir).unwrap();
        mac.sync();
        mac.app.resolve_empty(1, false, &mut mac.tx);
        mac.sync();
        assert!(!dir.exists());
        assert!(mac.doc("trip").is_none());
    }

    #[test]
    fn folders_share_a_drive_heading_but_never_files_or_sync_history() {
        let drive = Shared::new("folders");
        let root = &drive.0;
        let (a, b) = (root.join("folder-a"), root.join("folder-b"));
        std::fs::create_dir(&a).unwrap();
        std::fs::create_dir(&b).unwrap();
        assert!(chosen(root, root.parent().unwrap()).is_err());
        assert_eq!(chosen(root, root).unwrap().0, root.join(FOLDER));
        let mut mac = Mac::new();
        mac.app.add_drive(root.clone(), "Dropbox".into());
        let (dir, unused) = chosen(root, &a).unwrap();
        mac.app.add_folder(1, dir, unused, &mut mac.tx);
        assert_eq!(mac.app.link.places.len(), 2);
        assert_eq!(mac.app.link.title(1), "Dropbox");
        mac.app.transfer("trip", 1, false, &mut mac.tx);
        mac.sync();
        assert_eq!(scan(&a).unwrap().len(), 1);
        assert!(!root.join(FOLDER).exists());

        for path in [&b, &a, &b] {
            let (dir, unused) = chosen(root, path).unwrap();
            mac.app.add_folder(1, dir, unused, &mut mac.tx);
        }
        mac.app.transfer("books", 2, false, &mut mac.tx);
        mac.app.toggle_place(2);
        mac.app.fold_drive(1);
        mac.sync();
        mac.restart();
        mac.app.add_drive(root.clone(), "Dropbox".into());
        mac.sync();
        assert_eq!(mac.app.link.groups(false), [vec![0], vec![1, 2]]);
        assert_eq!(mac.app.link.title(1), "Dropbox › folder-a");
        assert_eq!(mac.app.link.title(2), "Dropbox › folder-b");
        assert!(mac.app.link.places[1].folded);
        assert!(mac.app.link.places[2].closed);
        assert!(file(&a, "trip").exists());
        assert!(file(&b, "books").exists());
        assert_eq!(scan(&b).unwrap().len(), 1);

        mac.app.toggle_visibility(&[1, 2], &mut mac.tx);
        mac.restart();
        mac.sync();
        assert_eq!(mac.app.link.groups(false), [vec![0]]);
        mac.app.toggle_visibility(&[1], &mut mac.tx);
        assert_eq!(mac.app.link.groups(false), [vec![0], vec![1]]);
        assert!(file(&a, "trip").exists() && file(&b, "books").exists());
        assert!(!root.join(FOLDER).exists());
    }

    #[test]
    fn an_existing_default_folder_is_kept_when_another_is_added() {
        let drive = Shared::new("existing-default");
        let root = &drive.0;
        let old = root.join(FOLDER);
        let new = root.join("Work");
        std::fs::create_dir(&old).unwrap();
        std::fs::create_dir(&new).unwrap();
        let mut mac = Mac::new();
        let budget = Saved::of(mac.doc("budget").unwrap());
        std::fs::write(file(&old, "budget"), budget.json()).unwrap();
        mac.app.add_drive(root.clone(), "Dropbox".into());
        let (dir, unused) = chosen(root, &new).unwrap();
        mac.app.add_folder(1, dir, unused, &mut mac.tx);
        assert_eq!(mac.app.link.title(1), "Dropbox › Tables");
        assert_eq!(mac.app.link.title(2), "Dropbox › Work");
        mac.sync();
        assert_eq!(scan(&old).unwrap().len(), 1);
        assert!(scan(&new).unwrap().is_empty());
    }

    #[test]
    fn only_the_table_placed_in_a_folder_ever_goes_there() {
        let cloud = Shared::new("five");
        let mut a = Mac::new();
        a.app.new_doc("Private", Sheet::default(), &mut a.tx);
        let i = a.join(&cloud.0);
        a.sync();
        assert_eq!(a.app.docs.len(), 5);
        assert!(cloud.files().is_empty());

        a.app.transfer("trip", i, false, &mut a.tx);
        a.app.toggle_place(i);
        a.sync();
        a.restart();
        assert!(a.app.link.places[i].closed);
        assert_eq!(a.app.location("trip"), i);
        a.set("budget", "only here");
        a.sync();
        assert_eq!(cloud.files(), ["trip.table"]);
        a.app.duplicate_doc("trip", &mut a.tx);
        let copy = a.app.doc().id.clone();
        a.sync();
        assert_eq!(cloud.files().len(), 2);

        a.delete("trip");
        a.delete(&copy);
        a.sync();
        a.restart();
        a.sync();
        assert!(cloud.files().is_empty());
        assert_eq!(a.app.docs.len(), 4);
        assert!(!a.app.link.places[i].empty);
        a.app.restore("trip", &mut a.tx);
        a.sync();
        assert_eq!(cloud.files(), ["trip.table"]);
        a.app.transfer("trip", LOCAL, false, &mut a.tx);
        a.sync();
        assert!(cloud.files().is_empty());
        a.app.undo(&mut a.tx, false);
        a.sync();
        assert_eq!(cloud.files(), ["trip.table"]);
    }

    #[test]
    fn keeping_an_emptied_drive_empty_only_trashes_its_tables() {
        let cloud = Shared::new("keep-empty");
        let other = Shared::new("unrelated");
        let mut a = Mac::new();
        let i = a.join(&cloud.0);
        let j = a.join(&other.0);
        a.app.transfer("budget", i, false, &mut a.tx);
        a.app.transfer("books", i, false, &mut a.tx);
        a.app.transfer("trip", j, false, &mut a.tx);
        a.sync();
        for name in cloud.files() {
            std::fs::remove_file(cloud.0.join(name)).unwrap();
        }
        a.sync();
        a.set("trip", "still syncing");
        a.sync();
        assert!(a.app.link.places[i].empty);
        assert!(cloud.files().is_empty());
        assert!(
            std::fs::read_to_string(file(&other.0, "trip"))
                .unwrap()
                .contains("still syncing")
        );
        a.app.resolve_empty(i, false, &mut a.tx);
        a.sync();
        a.restart();
        a.sync();
        assert!(cloud.files().is_empty());
        assert_eq!((a.app.docs.len(), a.app.deleted.len()), (2, 2));
        assert_eq!(a.app.location("mortgage"), LOCAL);
        a.app.restore("books", &mut a.tx);
        a.sync();
        assert_eq!(cloud.files(), ["books.table"]);
    }

    #[test]
    fn a_move_waits_for_the_destination_and_survives_a_restart() {
        let from = Shared::new("from");
        let to = Shared::new("to");
        let mut a = Mac::joined(&from);
        let i = a.join(&to.0);
        std::fs::remove_dir(&to.0).unwrap();
        a.app.transfer("trip", i, false, &mut a.tx);
        a.sync();
        a.restart();
        a.sync();
        assert_eq!(from.files().len(), 4);
        assert!(a.app.link.places[i].trouble.is_some());
        a.set("trip", "on its way");
        a.sync();
        std::fs::create_dir(&to.0).unwrap();
        a.sync();
        assert_eq!(to.files(), ["trip.table"]);
        assert_eq!(from.files().len(), 3);
        assert!(
            std::fs::read_to_string(file(&to.0, "trip"))
                .unwrap()
                .contains("on its way")
        );
        a.restart();
        a.sync();
        assert_eq!(a.app.docs.len(), 4);
        assert_eq!(a.app.location("trip"), i);
    }

    #[test]
    fn a_move_into_an_unopened_folder_never_overwrites_its_namesake() {
        let from = Shared::new("from-collision");
        let to = Shared::new("to-collision");
        let mut a = Mac::joined(&from);
        let mut b = Mac::joined(&to);
        b.set("trip", "theirs");
        b.sync();
        a.set("trip", "ours");
        a.sync();
        let i = a.join(&to.0);
        a.app.transfer("trip", i, false, &mut a.tx);
        a.sync();
        a.restart();
        a.sync();
        b.sync();
        assert_eq!(a.cell("trip"), "ours");
        assert_eq!(b.cell("trip"), "theirs");
        assert_eq!(a.app.location("trip"), i);
        assert_eq!(to.files().len(), 5);
        assert_eq!(from.files().len(), 3);
    }

    #[test]
    fn deleting_before_the_first_sync_keeps_both_tables_with_the_same_name() {
        let cloud = Shared::new("deleted-collision");
        let mut a = Mac::new();
        let mut b = Mac::joined(&cloud);
        b.set("trip", "theirs");
        b.sync();
        let i = a.join(&cloud.0);
        a.set("trip", "ours");
        a.app.transfer("trip", i, false, &mut a.tx);
        a.delete("trip");
        a.sync();
        a.restart();
        a.app.restore("trip", &mut a.tx);
        a.sync();
        b.sync();
        assert_eq!(a.cell("trip"), "ours");
        assert_eq!(b.cell("trip"), "theirs");
        assert_eq!(cloud.files().len(), 5);
    }

    #[test]
    fn an_unreadable_local_copy_is_not_a_deletion() {
        let cloud = Shared::new("unreadable");
        let mut mac = Mac::joined(&cloud);
        mac.set("trip", "saved");
        mac.sync();
        mac.app.prefs.set("table.trip", "broken").unwrap();
        mac.restart();
        mac.sync();
        assert!(file(&cloud.0, "trip").exists());
        assert_eq!(mac.cell("trip"), "saved");
    }

    #[test]
    fn an_existing_library_keeps_its_synced_tables_and_private_edits_apart() {
        let shared = Shared::new("legacy");
        let mut a = Mac::new();
        let budget = Saved::of(a.doc("budget").unwrap());
        std::fs::write(file(&shared.0, "budget"), budget.json()).unwrap();
        let synced = Synced::from([("budget".to_string(), hash(&budget))]);
        a.app
            .prefs
            .set("folder", &shared.0.display().to_string())
            .unwrap();
        a.app
            .prefs
            .set("synced", &serde_json::to_string(&synced).unwrap())
            .unwrap();
        a.restart();
        a.sync();
        assert_eq!(a.app.location("budget"), 1);
        assert_eq!(a.app.location("books"), LOCAL);
        a.set("books", "private");
        a.set("budget", "kept in the folder");
        a.sync();
        a.restart();
        a.sync();
        assert_eq!(shared.files(), ["budget.table"]);
        assert!(a.app.prefs.get::<String>("folder").is_none());
        assert_eq!(a.cell("books"), "private");
        assert!(
            std::fs::read_to_string(file(&shared.0, "budget"))
                .unwrap()
                .contains("kept in the folder")
        );
    }

    #[test]
    fn a_library_can_stay_empty_between_runs() {
        let shared = Shared::new("no-docs");
        let mut a = Mac::joined(&shared);
        for id in ["trip", "budget", "books", "mortgage"] {
            a.delete(id);
        }
        a.sync();
        a.restart();
        a.sync();
        assert!(a.app.docs.is_empty());
        assert!(shared.files().is_empty());
        assert_eq!(a.app.deleted.len(), 4);
        a.app.restore("budget", &mut a.tx);
        a.sync();
        assert_eq!(shared.files(), ["budget.table"]);
    }
}
