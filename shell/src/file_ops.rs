use std::{path::PathBuf, sync::atomic::{AtomicBool, AtomicU64}};
#[derive(Clone, Debug, PartialEq)]
pub enum Operation {
    CreateFolder { parent: PathBuf, name: String },
    Rename { source: PathBuf, name: String },
    Copy { source: PathBuf, directory: PathBuf, conflict: Conflict },
    Move { source: PathBuf, directory: PathBuf, conflict: Conflict },
    /// A file clipboard operation bound to the selection and inode seen at copy/cut.
    Paste { operation: Box<Operation>, expected: Identity, generation: String },
    Trash { source: PathBuf },
    Restore { source: PathBuf },
    Undo { source: PathBuf, expected: Identity, target: UndoTarget },
    /// Packs items of one folder into a new .zip or .tar.gz named like `archive`.
    Compress { sources: Vec<PathBuf>, archive: PathBuf },
    /// Unpacks an archive into a new folder beside it.
    Extract { archive: PathBuf },
}
impl Operation {
    pub fn inner(&self) -> &Operation {
        match self { Self::Paste { operation, .. } => operation, _ => self }
    }
    pub fn inner_mut(&mut self) -> &mut Operation {
        match self { Self::Paste { operation, .. } => operation, _ => self }
    }
}
/// What a copy or move does when its name is already taken where it goes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Conflict {
    /// Stop, so a person can choose.
    #[default]
    Ask,
    /// Give the newcomer a free name, such as "report (2).pdf".
    KeepBoth,
    /// Move what is there to Trash first, so the replacement can be undone.
    Replace,
    /// Leave both where they are.
    Skip,
}
#[derive(Clone, Debug, PartialEq)]
pub enum UndoTarget {
    Trash, Restore, Relocate(PathBuf),
    Replace { backup: PathBuf, previous: Identity, original: Option<PathBuf> },
}

#[derive(Clone, Debug)]
pub struct Identity {
    stamp: FileStamp,
    undo_tree: Option<Result<[u8;32], String>>,
    // On file systems without birth times, hold the inode so it cannot be reused.
    _pin: Option<std::sync::Arc<File>>,
}
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct FileStamp {
    dev: u64,
    ino: u64,
    born: Option<std::time::SystemTime>,
    modified: (i64, i64),
    changed: (i64, i64),
    mode: u32,
    size: u64,
}
impl FileStamp {
    // rename changes ctime on Linux. Compare ctime as well when verifying a
    // clipboard item before a transfer, but ignore it when following a rename.
    pub fn same_after_rename(&self, other: &Self) -> bool {
        (self.dev, self.ino, self.born, self.modified, self.mode, self.size) ==
            (other.dev, other.ino, other.born, other.modified, other.mode, other.size)
    }
}
impl PartialEq for Identity {
    fn eq(&self, other: &Self) -> bool {
        self.stamp.same_after_rename(&other.stamp)
    }
}
impl Identity {
    pub fn stamp(&self) -> &FileStamp { &self.stamp }
    pub fn read(path: &Path) -> Result<Self,String> {
        let fd = rustix::fs::open(path, rustix::fs::OFlags::PATH | rustix::fs::OFlags::NOFOLLOW
            | rustix::fs::OFlags::CLOEXEC, rustix::fs::Mode::empty()).map_err(|e|e.to_string())?;
        let handle = File::from(fd);
        let m = handle.metadata().map_err(|e|e.to_string())?;
        let born = m.created().ok();
        Ok(Self { undo_tree: None, stamp:FileStamp {dev:m.dev(), ino:m.ino(), born, modified:(m.mtime(),m.mtime_nsec()), changed:(m.ctime(),m.ctime_nsec()),
            mode:m.mode(), size:m.size()}, _pin:born.is_none().then(||std::sync::Arc::new(handle)) })
    }
    /// An undo that trashes or exchanges a directory also binds its descendants.
    /// A large or unreadable tree can still be copied; its undo fails closed.
    fn capture_tree(mut self, path: &Path, cancelled: &AtomicBool) -> Self {
        if self.is_directory() {
            self.undo_tree = Some(tree_digest(path, cancelled));
        }
        self
    }
    fn is_directory(&self) -> bool { self.stamp.mode & 0o170000 == 0o040000 }
    fn verify_tree(&self, path: &Path, cancelled: &AtomicBool) -> Result<(),String> {
        self.verify(path)?;
        if !self.is_directory() { return Ok(()) }
        let expected = self.undo_tree.as_ref().ok_or("No directory fingerprint was recorded for undo")?
            .as_ref().map_err(|why|format!("Cannot safely undo {}: {why}",path.display()))?;
        let observed = tree_digest(path, cancelled)?;
        if *expected == observed { Ok(()) } else { Err(format!("Contents of {} have changed; undo stopped.",path.display())) }
    }
    fn verify(&self, path: &Path) -> Result<(),String> {
        if Self::read(path).as_ref() == Ok(self) { Ok(()) } else {
            Err(format!("{} changed or was moved. The item no longer matches this operation.",path.display()))
        }
    }
}

/// Traverse through pinned directory descriptors and never follow symlinks.
fn tree_digest(root: &Path, cancelled: &AtomicBool) -> Result<[u8; 32], String> {
    use sha2::{Digest, Sha256};
    const MAX_BYTES: u64 = 64 * 1024 * 1024;
    const MAX_ENTRIES: usize = 8192;
    fn visit(dir: &Path, depth: usize, items: &mut usize, remaining: &mut u64,
             hash: &mut Sha256, cancelled: &AtomicBool) -> Result<(), String> {
        check(cancelled)?;
        if depth > 64 { return Err("Directory exceeds the undo depth limit".into()); }
        use rustix::fs::{open, Mode, OFlags};
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let fd = open(dir, flags | OFlags::DIRECTORY, Mode::empty()).map_err(|e| e.to_string())?;
        let pinned = PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()));
        let mut names = Vec::new();
        for entry in fs::read_dir(&pinned).map_err(|e| e.to_string())? {
            *items += 1;
            if *items > MAX_ENTRIES { return Err("Directory exceeds the undo entry limit".into()); }
            names.push(entry.map_err(|e|e.to_string())?.file_name());
        }
        names.sort_unstable();
        hash.update((names.len() as u64).to_le_bytes());
        for name in names {
            check(cancelled)?;
            let path = pinned.join(&name);
            let meta = fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name.as_bytes());
            hash.update(meta.mode().to_le_bytes());
            for word in [meta.dev(), meta.ino(), meta.size(), meta.mtime() as u64, meta.mtime_nsec() as u64,
                         meta.ctime() as u64, meta.ctime_nsec() as u64] {
                hash.update(word.to_le_bytes());
            }
            if meta.is_dir() {
                visit(&path, depth+1, items, remaining, hash, cancelled)?;
            } else if meta.is_file() {
                if meta.len() > *remaining { return Err("Directory exceeds the 64 MiB undo verification limit".into()); }
                let fd = open(&path, flags | OFlags::NONBLOCK, Mode::empty()).map_err(|e|e.to_string())?;
                let mut input = File::from(fd);
                let actual = input.metadata().map_err(|e|e.to_string())?;
                if !actual.is_file() || actual.ino() != meta.ino() || actual.dev() != meta.dev() {
                    return Err("Directory changed while checking it for undo".into());
                }
                let mut buffer = [0; 16384];
                loop {
                    check(cancelled)?;
                    let n = input.read(&mut buffer).map_err(|e|e.to_string())?;
                    if n == 0 {break;}
                    *remaining = remaining.checked_sub(n as u64).ok_or("Directory exceeds the undo verification limit")?;
                    hash.update(&buffer[..n]);
                }
            } else if meta.is_symlink() {
                let target = fs::read_link(&path).map_err(|e|e.to_string())?;
                hash.update((target.as_os_str().len() as u64).to_le_bytes());
                hash.update(target.as_os_str().as_bytes());
            }
        }
        Ok(())
    }
    let mut hash = Sha256::new();
    let mut remaining = MAX_BYTES;
    visit(root, 0, &mut 0, &mut remaining, &mut hash, cancelled)?;
    Ok(hash.finalize().into())
}

pub struct Completed {
    pub path: PathBuf,
    pub message: String,
    pub(crate) identity: Option<Identity>,
    replaced: Option<(PathBuf, Identity)>,
    pub skipped: bool,
}
use std::{fs::{self, File, OpenOptions}, io::{Read, Write}, path::{Path, Component}, os::{fd::AsRawFd, unix::{ffi::OsStrExt, fs::{OpenOptionsExt, PermissionsExt, MetadataExt, DirBuilderExt}}}, sync::atomic::Ordering};

fn check(cancelled: &AtomicBool) -> Result<(), String> {
    if cancelled.load(Ordering::Relaxed) { Err("Operation cancelled".into()) } else { Ok(()) }
}
fn safe_path(path: &Path) -> Result<(), String> {
    if !path.is_absolute() || path.parent().is_none() || path.components().any(|c| matches!(c, Component::ParentDir | Component::CurDir)) {
        return Err("An absolute, non-root path without relative components is required".into());
    }
    Ok(())
}
fn name_valid(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') || name.contains('\0') { Err("Enter a single folder or file name".into()) } else { Ok(()) }
}
fn rename_safe(source: &Path, target: &Path) -> Result<(), String> {
    rustix::fs::renameat_with(rustix::fs::CWD, source, rustix::fs::CWD, target, rustix::fs::RenameFlags::NOREPLACE)
        .map_err(|e| if e == rustix::io::Errno::XDEV { "Cannot move across filesystems; source was preserved. Copy the item first.".into() } else { format!("Cannot move item (source preserved): {e}") })
}
fn done(path: PathBuf, message: &str, identity: Identity) -> Completed {
    Completed { path, message: message.into(), identity: Some(identity), replaced: None, skipped: false }
}

// No Linux rename accepts an expected inode. Verify both sides of the rename
// and put a concurrently substituted object back without overwriting anything.
fn rename_checked(source: &Path, target: &Path, expected: &Identity) -> Result<(),String> {
    expected.verify(source)?;
    rename_safe(source, target)?;
    if let Err(error) = expected.verify(target) {
        return match rename_safe(target, source) {
            Ok(()) => Err(error),
            Err(rollback) => Err(format!("{error} Could not return the item from {}: {rollback}",target.display())),
        };
    }
    Ok(())
}
/// Where a copy or move would put its item.
pub fn target_of(operation: &Operation) -> Option<PathBuf> {
    match operation.inner() {
        Operation::Copy { source, directory, .. } | Operation::Move { source, directory, .. } => source.file_name().map(|name| directory.join(name)),
        _ => None,
    }
}
/// The first of "name", "name (2)", "name (3)"… not taken in `directory`, the
/// number before the extension.
pub fn free_name(directory: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = directory.join(name);
    if fs::symlink_metadata(&first).is_err() { return first; }
    let path = Path::new(name);
    let text = name.to_string_lossy();
    let (stem, extension) = match (path.file_stem(), path.extension()) {
        (Some(stem), Some(extension)) if !text.starts_with('.') || text.matches('.').count() > 1 => (stem.to_string_lossy().into_owned(), format!(".{}", extension.to_string_lossy())),
        _ => (text.into_owned(), String::new()),
    };
    (2..).map(|n| directory.join(format!("{stem} ({n}){extension}"))).find(|candidate| fs::symlink_metadata(candidate).is_err()).unwrap()
}
/// For replace, the incoming object is staged at its reserved Trash path. The
/// exchange publishes the new object and gives the old one its final Trash name
/// in one operation. Errors before publication leave the destination in place.
fn publish(incoming: &Path, source: &Path, directory: &Path, conflict: Conflict,
           cancelled: &AtomicBool, message: &str, expected: Option<Identity>) -> Result<Completed, String> {
    let name = source.file_name().ok_or("Missing source name")?;
    let mut target = directory.join(name);
    check(cancelled)?;
    let exists = match fs::symlink_metadata(&target) {
        Ok(_) => true, Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => return Err(e.to_string()),
    };
    if exists && conflict == Conflict::Skip { return Ok(skipped(source.to_owned())); }
    let identity = match expected { Some(identity) => identity, None => Identity::read(incoming)? };
    if exists {
        match conflict {
            Conflict::Ask => return Err("Destination already exists".into()),
            Conflict::KeepBoth => target = free_name(directory, name),
            Conflict::Replace => {
                let root = trash_root().ok_or("Home directory is unavailable")?;
                return publish_replacement(incoming, source, &target, &root, cancelled, message, identity);
            },
            Conflict::Skip => unreachable!(),
        }
    }
    let identity = if incoming != source { identity.capture_tree(incoming, cancelled) } else { identity };
    check(cancelled)?;
    rename_checked(incoming, &target, &identity)?;
    Ok(done(target, message, identity))
}

fn publish_replacement(incoming: &Path, source: &Path, target: &Path, root: &Path,
                       cancelled: &AtomicBool, message: &str, identity: Identity) -> Result<Completed,String> {
    let old = Identity::read(target)?.capture_tree(target, cancelled);
    let identity = identity.capture_tree(incoming, cancelled);
    let original = Identity::read(source)?;
    if original.stamp.dev == old.stamp.dev && original.stamp.ino == old.stamp.ino { return Err("An item cannot replace itself".into()); }
    // Moving into an ancestor of the source would otherwise pull the source into Trash.
    if fs::symlink_metadata(target).map_err(|e|e.to_string())?.is_dir() {
        let parent = fs::canonicalize(source.parent().ok_or("Missing parent")?).map_err(|e|e.to_string())?;
        if parent.starts_with(fs::canonicalize(target).map_err(|e|e.to_string())?) {
            return Err("Cannot replace a folder containing the source".into());
        }
    }
    protect_trash_storage(incoming, root)?;
    let (backup, record) = reserve_trash(target, root)?;
    let stage = check(cancelled).and_then(|()|rename_checked(incoming, &backup, &identity));
    if let Err(error) = stage { let _ = fs::remove_file(record); return Err(error); }
    let result = check(cancelled).and_then(|()|exchange_checked(&backup, &identity, target, &old));
    if let Err(error) = result {
        return match rename_checked(&backup, incoming, &identity) {
            Ok(()) => { let _ = fs::remove_file(record); Err(error) },
            Err(why) => Err(format!("{error} The incoming item was retained at {}: {why}", backup.display())),
        };
    }
    Ok(Completed { replaced: Some((backup, old)), ..done(target.to_owned(), message, identity) })
}

fn exchange_checked(a:&Path, first:&Identity, b:&Path, second:&Identity)->Result<(),String> {
    first.verify(a)?;
    second.verify(b)?;
    let swap = || rustix::fs::renameat_with(rustix::fs::CWD,a,rustix::fs::CWD,b,
        rustix::fs::RenameFlags::EXCHANGE).map_err(|e|format!("Cannot exchange {} and {}: {e}",a.display(),b.display()));
    swap()?;
    if let Err(changed) = first.verify(b).and_then(|()|second.verify(a)) {
        // Restore only while the incoming item still occupies its published location.
        first.verify(b).and_then(|()|swap()).map_err(|e|format!("{changed} Both paths require review: {e}"))?;
        return Err(changed);
    }
    Ok(())
}

fn undo_replacement(source:&Path, expected:&Identity, backup:&Path, previous:&Identity,
                    original:Option<&Path>, root:&Path, cancelled:&AtomicBool)->Result<Completed,String> {
    let (backup,record,recorded_target) = read_trash_entry(backup,root)?;
    let actual = fs::canonicalize(source.parent().ok_or("Missing source parent")?).map_err(|e|e.to_string())?
        .join(source.file_name().ok_or("Missing source name")?);
    if actual != recorded_target {return Err("The replacement’s Trash record changed.".into());}
    if original.is_some_and(|path|fs::symlink_metadata(path).is_ok()) {
        return Err("The original name is occupied. Neither item was moved.".into());
    }
    check(cancelled)?;
    expected.verify_tree(source,cancelled)?;
    previous.verify_tree(&backup,cancelled)?;
    exchange_checked(source,expected,&backup,previous)?;
    if let Err(error) = expected.verify_tree(&backup,cancelled).and_then(|()| previous.verify_tree(source,cancelled)) {
        exchange_checked(&backup,expected,source,previous).map_err(|e|format!("{error}. Recovery needed: {e}"))?;
        return Err(error);
    }
    let path = if let Some(original) = original {
        if let Err(error) = rename_checked(&backup,original,expected) {
            exchange_checked(&backup,expected,source,previous).map_err(|e|format!("{error}. Recovery needed: {e}"))?;
            return Err(error);
        }
        let _ = fs::remove_file(record);
        original.to_owned()
    } else {
        // The copied item is now in Trash. The same record refers to its original name.
        backup
    };
    Ok(done(path,"Replacement undone",expected.clone()))
}

fn skipped(source: PathBuf) -> Completed {
    Completed { path: source, message: "Item skipped".into(), identity: None, replaced: None, skipped: true }
}
pub fn execute(operation: Operation, cancelled: &AtomicBool, progress: &AtomicU64) -> Result<Completed, String> {
    progress.store(0,Ordering::Relaxed); check(cancelled)?;
    let (operation, expected) = match operation {
        Operation::Paste {operation, expected, ..} => {
            let source = match operation.as_ref() {
                Operation::Copy { source, .. } | Operation::Move { source, .. } => source,
                _ => return Err("Unsupported clipboard operation".into()),
            };
            if Identity::read(source)?.stamp() != expected.stamp() {
                return Err(format!("{} changed after it was copied or cut", source.display()));
            }
            (*operation, Some(expected))
        }
        other => (other, None),
    };
    match operation {
        Operation::Paste {..} => unreachable!(),
        Operation::CreateFolder {parent,name} => {
            name_valid(&name)?; if !parent.is_absolute() { return Err("Folder must be absolute".into()); }
            let target=parent.join(name); fs::create_dir(&target).map_err(|e|e.to_string())?; let identity=Identity::read(&target)?.capture_tree(&target,cancelled); Ok(done(target,"Folder created",identity))
        },
        Operation::Rename {source,name} => {
            safe_path(&source)?; name_valid(&name)?;
            let target=source.parent().unwrap().join(name); check(cancelled)?; let identity=Identity::read(&source)?; rename_checked(&source,&target,&identity)?; Ok(done(target,"Item renamed",identity))
        },
        Operation::Move {source,directory,conflict} => {
            safe_path(&source)?; if !directory.is_absolute() { return Err("Destination must be absolute".into()); }
            check(cancelled)?;
            publish(&source, &source, &directory, conflict, cancelled, "Item moved", expected)
        },
        Operation::Copy {source,directory,conflict} => copy_staged(&source,&directory,conflict,cancelled,progress,expected.as_ref()),
        Operation::Trash {source} => trash_at(&source,&trash_root().ok_or("Home directory is unavailable")?,cancelled),
        Operation::Compress {sources,archive} => compress(&sources,&archive,cancelled),
        Operation::Extract {archive} => extract(&archive,cancelled),
        Operation::Restore {source} => restore_at(&source,&trash_root().ok_or("Home directory is unavailable")?,cancelled),
        Operation::Undo {source, expected, target} => match target {
            UndoTarget::Trash => {
                expected.verify_tree(&source,cancelled)?;
                trash_checked(&source,&trash_root().ok_or("Home directory is unavailable")?,cancelled,&expected)
            },
            UndoTarget::Restore => restore_checked(&source,&trash_root().ok_or("Home directory is unavailable")?,cancelled,&expected),
            UndoTarget::Replace {backup, previous, original} => undo_replacement(&source,&expected,&backup,&previous,
                original.as_deref(),&trash_root().ok_or("Home directory is unavailable")?,cancelled),
            UndoTarget::Relocate(original) => {
                check(cancelled)?;
                rename_checked(&source,&original,&expected)?;
                Ok(done(original,"Item returned to its original location",expected))
            }
        },
    }
}
fn copy_staged(source:&Path,directory:&Path,conflict:Conflict,cancelled:&AtomicBool,progress:&AtomicU64,expected:Option<&Identity>)->Result<Completed,String> {
    safe_path(source)?; if !directory.is_absolute() { return Err("Destination must be absolute".into()); }
    let directory=fs::canonicalize(directory).map_err(|e|e.to_string())?;
    let name = source.file_name().ok_or("Missing source name")?;
    if conflict == Conflict::Ask && fs::symlink_metadata(directory.join(name)).is_ok() { return Err("Destination already exists".into()); }
    let meta=fs::symlink_metadata(source).map_err(|e|e.to_string())?;
    if meta.is_dir() {
        let original=fs::canonicalize(source).map_err(|e|e.to_string())?;
        if directory.starts_with(&original) { return Err("Cannot copy a folder into itself".into()); }
    }
    let stage=tempfile::Builder::new().prefix(".desui-copy-").tempdir_in(&directory).map_err(|e|e.to_string())?;
    let payload=stage.path().join("payload"); let mut count=0;
    let mut modes = Vec::new();
    copy_node(source,&payload,0,&mut count,cancelled,progress,&mut modes)?;
    // Children first: a read-only parent is sealed only after its children.
    // Restore write/traverse access before TempDir cleanup on any failed publish.
    let result = (|| {
        for (path,mode) in &modes {
            check(cancelled)?;
            fs::set_permissions(path,fs::Permissions::from_mode(*mode)).map_err(|e|e.to_string())?;
        }
        if let Some(expected) = expected {
            if Identity::read(source)?.stamp() != expected.stamp() { return Err("The clipboard source changed during the copy".into()); }
        }
        publish(&payload,source,&directory,conflict,cancelled,"Item copied",None)
    })();
    if payload.exists() {
        for (path,_) in modes.iter().rev() {
            let _ = fs::set_permissions(path,fs::Permissions::from_mode(0o700));
        }
    }
    result
}
fn copy_node(source:&Path,target:&Path,depth:usize,count:&mut usize,cancelled:&AtomicBool,progress:&AtomicU64,
             modes:&mut Vec<(PathBuf,u32)>)->Result<(),String> {
    check(cancelled)?; *count+=1;
    if depth>128 || *count>100_000 { return Err("Copy exceeds the folder depth or entry limit".into()); }
    let meta=fs::symlink_metadata(source).map_err(|e|e.to_string())?;
    if meta.file_type().is_symlink() {
        let link=fs::read_link(source).map_err(|e|e.to_string())?;
        std::os::unix::fs::symlink(link,target).map_err(|e|e.to_string())?;
    } else if meta.is_dir() {
        let fd=rustix::fs::open(source,rustix::fs::OFlags::RDONLY|rustix::fs::OFlags::DIRECTORY|rustix::fs::OFlags::NOFOLLOW|rustix::fs::OFlags::CLOEXEC,rustix::fs::Mode::empty()).map_err(|e|e.to_string())?;
        fs::create_dir(target).map_err(|e|e.to_string())?;
        fs::set_permissions(target,fs::Permissions::from_mode(0o700)).map_err(|e|e.to_string())?;
        let pinned=PathBuf::from(format!("/proc/self/fd/{}",fd.as_raw_fd()));
        for entry in fs::read_dir(&pinned).map_err(|e|e.to_string())? {
            let entry=entry.map_err(|e|e.to_string())?;
            copy_node(&pinned.join(entry.file_name()),&target.join(entry.file_name()),depth+1,count,cancelled,progress,modes)?;
        }
        modes.push((target.to_owned(),meta.permissions().mode() & 0o777));
    } else if meta.is_file() {
        let fd=rustix::fs::open(source,rustix::fs::OFlags::RDONLY|rustix::fs::OFlags::NOFOLLOW|rustix::fs::OFlags::NONBLOCK|rustix::fs::OFlags::CLOEXEC,rustix::fs::Mode::empty()).map_err(|e|e.to_string())?;
        let mut input=File::from(fd); if !input.metadata().map_err(|e|e.to_string())?.is_file() { return Err("Source changed to an unsupported file type".into()); }
        let mut output=OpenOptions::new().write(true).create_new(true).mode(0o600).open(target).map_err(|e|e.to_string())?;
        let mut bytes=vec![0;65536]; loop { check(cancelled)?; let n=input.read(&mut bytes).map_err(|e|e.to_string())?; if n==0 { break; } output.write_all(&bytes[..n]).map_err(|e|e.to_string())?; progress.fetch_add(n as u64,Ordering::Relaxed); }
        output.sync_all().map_err(|e|e.to_string())?;
        output.set_permissions(fs::Permissions::from_mode(meta.permissions().mode() & 0o777)).map_err(|e|e.to_string())?;
    } else { return Err("Sockets, devices and named pipes cannot be copied".into()); }
    Ok(())
}
fn private_dir(path:&Path)->Result<(),String> {
    if !path.exists() { fs::DirBuilder::new().recursive(true).mode(0o700).create(path).map_err(|e|e.to_string())?; }
    let meta=fs::symlink_metadata(path).map_err(|e|e.to_string())?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid()!=rustix::process::getuid().as_raw() || meta.permissions().mode() & 0o077 != 0 { return Err("Trash must be an owned, private directory without symlinks".into()); }
    Ok(())
}
// Resolve existing ancestors without creating the future Trash directories.
fn canonical_future_path(path:&Path)->Result<PathBuf,String> {
    match fs::canonicalize(path) {
        Ok(path)=>Ok(path),
        Err(error) if error.kind()==std::io::ErrorKind::NotFound=> {
            let parent=path.parent().ok_or("Cannot resolve Trash location")?;
            let name=path.file_name().ok_or("Cannot resolve Trash location")?;
            Ok(canonical_future_path(parent)?.join(name))
        },
        Err(error)=>Err(format!("Cannot resolve Trash location: {error}")),
    }
}
fn protect_trash_storage(source:&Path,root:&Path)->Result<(),String> {
    let root=canonical_future_path(root)?;
    // Canonicalize only the parent: a symlink outside Trash is an item, not its target.
    let source_location=fs::canonicalize(source.parent().ok_or("Missing source parent")?).map_err(|e|e.to_string())?.join(source.file_name().ok_or("Missing source name")?);
    if source_location.starts_with(&root) {return Err("Cannot trash the Trash folder, its service folders, or items already inside Trash".into());}
    let metadata=fs::symlink_metadata(source).map_err(|e|e.to_string())?;
    if metadata.is_dir() {
        let directory=fs::canonicalize(source).map_err(|e|e.to_string())?;
        if root.starts_with(&directory) {return Err("Cannot trash a folder containing your Trash storage".into());}
    }
    Ok(())
}
fn reserve_trash(source:&Path, root:&Path)->Result<(PathBuf,PathBuf),String> {
    safe_path(source)?; protect_trash_storage(source,root)?; private_dir(root)?;
    let files=root.join("files");let info=root.join("info");private_dir(&files)?;private_dir(&info)?;
    let original=fs::canonicalize(source.parent().ok_or("Missing source parent")?).map_err(|e|e.to_string())?.join(source.file_name().ok_or("Missing source name")?);
    let mut record=tempfile::Builder::new().prefix("desui-").suffix(".trashinfo").tempfile_in(&info).map_err(|e|e.to_string())?;
    let encoded=original.as_os_str().as_bytes().iter().map(|&b|if b.is_ascii_alphanumeric() || b"/-._~".contains(&b) { (b as char).to_string() } else {format!("%{b:02X}")}).collect::<String>();
    write!(record,"[Trash Info]\nPath={}\nDeletionDate={}\n",encoded,chrono::Local::now().format("%Y-%m-%dT%H:%M:%S")).map_err(|e|e.to_string())?;
    record.as_file().sync_all().map_err(|e|e.to_string())?;
    let name=record.path().file_name().unwrap().to_string_lossy().trim_end_matches(".trashinfo").to_string(); let target=files.join(name);
    let (_,metadata_path)=record.keep().map_err(|e|format!("Cannot save Trash metadata: {e}"))?;
    Ok((target,metadata_path))
}

fn trash_at(source:&Path,root:&Path,cancelled:&AtomicBool)->Result<Completed,String> {
    trash_checked(source,root,cancelled,&Identity::read(source)?)
}

fn trash_checked(source:&Path,root:&Path,cancelled:&AtomicBool,expected:&Identity)->Result<Completed,String> {
    check(cancelled)?;
    expected.verify(source)?;
    let (target, metadata_path) = reserve_trash(source,root)?;
    if let Err(error)=check(cancelled).and_then(|()|rename_checked(source,&target,expected)) {
        let _=fs::remove_file(metadata_path); return Err(error);
    }
    if expected.undo_tree.is_some() {
        if let Err(error) = expected.verify_tree(&target,cancelled) {
            rename_checked(&target,source,expected).map_err(|e|format!("{error}. Recovery needed: {e}"))?;
            let _ = fs::remove_file(metadata_path);
            return Err(error);
        }
    }
    Ok(done(target,"Item moved to Trash",expected.clone()))
}
/// The archive formats Files makes and opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Archive { Zip, TarGz, TarXz, TarBz2, Tar, SevenZip }
impl Archive {
    pub fn of(path: &Path) -> Option<Archive> {
        let name = path.file_name()?.to_string_lossy().to_ascii_lowercase();
        [(".tar.gz", Archive::TarGz), (".tgz", Archive::TarGz), (".tar.xz", Archive::TarXz), (".txz", Archive::TarXz), (".tar.bz2", Archive::TarBz2),
         (".tar", Archive::Tar), (".zip", Archive::Zip), (".7z", Archive::SevenZip)]
            .into_iter().find(|(ending, _)| name.ends_with(ending)).map(|(_, kind)| kind)
    }
    /// The name without what marks it as an archive: "photos.tar.gz" → "photos".
    pub fn stem(path: &Path) -> String {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        for ending in [".tar.gz", ".tar.xz", ".tar.bz2", ".tgz", ".txz", ".tar", ".zip", ".7z"] {
            if name.to_ascii_lowercase().ends_with(ending) && name.len() > ending.len() { return name[..name.len() - ending.len()].to_string(); }
        }
        name
    }
}
/// Runs a packing tool, stopping it when cancelled.
fn run_tool(mut command: std::process::Command, cancelled: &AtomicBool) -> Result<(), String> {
    use std::os::unix::process::CommandExt;
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command.process_group(0).stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null()).stderr(std::process::Stdio::piped())
        .spawn().map_err(|e| format!("{program} could not run: {e}. Install it to use this format."))?;
    let mut stderr = child.stderr.take().expect("requested piped stderr");
    let result = (|| {
        rustix::fs::fcntl_setfl(&stderr, rustix::fs::OFlags::NONBLOCK).map_err(|e| e.to_string())?;
        let mut tail = Vec::new();
        let mut buf = [0;8192];
        let mut status = None;
        loop {
            check(cancelled)?;
            match stderr.read(&mut buf) {
                Ok(n) if n > 0 => {
                    let excess = (tail.len() + n).saturating_sub(buf.len());
                    tail.drain(..excess);
                    tail.extend_from_slice(&buf[..n]);
                    continue;
                },
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => return Err(e.to_string()),
                _ => {},
            }
            // Drain once more after observing exit; the last write may have
            // happened between a nonblocking read and the exit notification.
            if let Some(code) = status { break Ok((code,tail)); }
            status = child.try_wait().map_err(|e|e.to_string())?;
            if status.is_none() { std::thread::sleep(std::time::Duration::from_millis(12)); }
        }
    })();
    let (status,tail) = match result {
        Ok(value) => value,
        Err(error) => {
            if child.try_wait().ok().flatten().is_none() {
                if let Some(group) = rustix::process::Pid::from_raw(child.id() as i32) {
                    let _ = rustix::process::kill_process_group(group,rustix::process::Signal::KILL);
                }
                let _ = child.kill();
                let _ = child.wait();
            }
            return Err(error);
        }
    };
    if status.success() { return Ok(()); }
    let text = String::from_utf8_lossy(&tail);
    let last = text.lines().rev().map(str::trim).find(|line|!line.is_empty()).unwrap_or("");
    Err(if last.is_empty() {format!("{program} failed ({status})")} else {format!("{program}: {last}")})
}

fn compress(sources: &[PathBuf], archive: &Path, cancelled: &AtomicBool) -> Result<Completed, String> {
    let directory = archive.parent().ok_or("Missing archive folder")?;
    if sources.is_empty() { return Err("Nothing to compress".into()); }
    let mut names = Vec::new();
    for source in sources {
        safe_path(source)?;
        if source.parent() != Some(directory) { return Err("Compress items from one folder into that folder".into()); }
        names.push(source.file_name().ok_or("Missing source name")?.to_os_string());
    }
    let kind = Archive::of(archive).ok_or("Name the archive .zip or .tar.gz")?;
    // Packed under a private name, then given its own once whole.
    let stage = tempfile::Builder::new().prefix(".desui-archive-").tempdir_in(directory).map_err(|e| e.to_string())?;
    // Its real name inside the staging folder, as zip and 7z add their ending to a bare one.
    let packed = stage.path().join(archive.file_name().ok_or("Missing archive name")?);
    let mut command;
    match kind {
        Archive::Zip => { command = std::process::Command::new("zip"); command.current_dir(directory).args(["-r", "-q", "-y"]).arg(&packed).arg("--").args(&names); },
        Archive::SevenZip => { command = std::process::Command::new("7z"); command.current_dir(directory).args(["a", "-bd", "-y", "-t7z"]).arg(&packed).arg("--").args(&names); },
        tar => {
            let flag = match tar { Archive::TarGz => "-czf", Archive::TarXz => "-cJf", Archive::TarBz2 => "-cjf", _ => "-cf" };
            command = std::process::Command::new("tar"); command.arg(flag).arg(&packed).arg("-C").arg(directory).arg("--").args(&names);
        },
    }
    run_tool(command, cancelled)?;
    let made = packed;
    let target = free_name(directory, archive.file_name().ok_or("Missing archive name")?);
    check(cancelled)?; let identity = Identity::read(&made)?; rename_checked(&made, &target, &identity)?;
    Ok(done(target, "Archive created", identity))
}
fn extract(archive: &Path, cancelled: &AtomicBool) -> Result<Completed, String> {
    safe_path(archive)?;
    let directory = archive.parent().ok_or("Missing archive folder")?;
    let kind = Archive::of(archive).ok_or("Not an archive Files can open")?;
    let stage = tempfile::Builder::new().prefix(".desui-extract-").tempdir_in(directory).map_err(|e| e.to_string())?;
    let mut command;
    match kind {
        Archive::Zip => { command = std::process::Command::new("unzip"); command.arg("-q").arg(archive).arg("-d").arg(stage.path()); },
        Archive::SevenZip => { command = std::process::Command::new("7z"); command.args(["x", "-bd", "-y"]).arg(format!("-o{}", stage.path().display())).arg(archive); },
        _ => { command = std::process::Command::new("tar"); command.arg("-xf").arg(archive).arg("-C").arg(stage.path()).args(["--no-same-owner", "--no-same-permissions"]); },
    }
    run_tool(command, cancelled)?;
    check(cancelled)?;
    // One folder inside comes out as itself; anything else goes in a folder named for the archive.
    let inside: Vec<_> = fs::read_dir(stage.path()).map_err(|e| e.to_string())?.flatten().collect();
    let (target,identity) = match inside.as_slice() {
        [only] if only.file_type().is_ok_and(|t| t.is_dir()) => {
            let target = free_name(directory, &only.file_name());
            let identity = Identity::read(&only.path())?.capture_tree(&only.path(),cancelled);
            check(cancelled)?;
            rename_checked(&only.path(), &target, &identity)?;
            (target,identity)
        },
        _ => {
            let target = free_name(directory, std::ffi::OsStr::new(&Archive::stem(archive)));
            let _ = fs::set_permissions(stage.path(), fs::Permissions::from_mode(0o755));
            let identity = Identity::read(stage.path())?.capture_tree(stage.path(),cancelled);
            check(cancelled)?;
            rename_checked(stage.path(), &target, &identity)?;
            (target,identity)
        },
    };
    Ok(done(target, "Archive extracted", identity))
}
/// What puts a finished operation back as it was, in the order to run it; empty
/// when there is nothing to put back.
pub fn reverse(operation: &Operation, completed: &Completed) -> Vec<Operation> {
    let operation = operation.inner();
    let Some(identity) = &completed.identity else { return Vec::new(); };
    let target = match operation {
        Operation::Rename {source,..} | Operation::Move {source,..} => UndoTarget::Relocate(source.clone()),
        Operation::Trash {..} => UndoTarget::Restore,
        Operation::Paste {..} | Operation::Undo {..} => return Vec::new(),
        Operation::Copy {..} | Operation::CreateFolder {..} | Operation::Restore {..}
            | Operation::Compress {..} | Operation::Extract {..} => UndoTarget::Trash,
    };
    let target = if let Some((backup,previous)) = &completed.replaced {
        UndoTarget::Replace {backup:backup.clone(),previous:previous.clone(), original:match operation {
            Operation::Move {source,..} => Some(source.clone()), _ => None,
        }}
    } else { target };
    vec![Operation::Undo { source:completed.path.clone(), expected:identity.clone(), target }]
}
fn trash_root() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p|p.is_absolute())
        .or_else(||std::env::var_os("HOME").map(PathBuf::from).filter(|p|p.is_absolute()).map(|h|h.join(".local/share")))
        .map(|data|data.join("Trash"))
}
/// Resolve the user's home Trash folder without filesystem I/O.
pub fn trash_files() -> Option<PathBuf> {
    trash_root().map(|root|root.join("files"))
}
/// Read an item's original name. Call only from a background worker: this reads metadata.
pub fn trash_original_name(source:&Path)->Option<std::ffi::OsString> {
    trash_original_name_at(source,&trash_root()?)
}
fn require_private_dir(path:&Path)->Result<(),String> {
    let meta=fs::symlink_metadata(path).map_err(|e|format!("Trash folder is unavailable: {e}"))?;
    if !meta.is_dir() || meta.file_type().is_symlink() || meta.uid()!=rustix::process::getuid().as_raw() || meta.permissions().mode() & 0o077 != 0 {
        return Err("Trash must be an owned, private directory without symlinks".into());
    }
    Ok(())
}
fn decode_trash_path(encoded:&[u8])->Result<PathBuf,String> {
    use std::{ffi::OsString,os::unix::ffi::OsStringExt};
    let mut bytes=Vec::with_capacity(encoded.len());let mut index=0;
    while index<encoded.len() {
        let byte=if encoded[index]==b'%' {
            let digits=encoded.get(index+1..index+3).ok_or("Invalid percent escape in Trash metadata")?;
            let high=(digits[0] as char).to_digit(16).ok_or("Invalid percent escape in Trash metadata")?;
            let low=(digits[1] as char).to_digit(16).ok_or("Invalid percent escape in Trash metadata")?;
            index+=3;((high<<4)|low) as u8
        } else {let byte=encoded[index];index+=1;byte};
        if byte==0 {return Err("Trash metadata contains a null byte".into());}
        bytes.push(byte);
    }
    let path=PathBuf::from(OsString::from_vec(bytes));safe_path(&path)?;Ok(path)
}
fn read_trash_entry(source:&Path,root:&Path)->Result<(PathBuf,PathBuf,PathBuf),String> {
    safe_path(source)?;
    require_private_dir(root)?;let files=root.join("files");let info=root.join("info");require_private_dir(&files)?;require_private_dir(&info)?;
    let files=fs::canonicalize(&files).map_err(|e|e.to_string())?;
    let source_parent=fs::canonicalize(source.parent().ok_or("Missing Trash item parent")?).map_err(|e|e.to_string())?;
    if source_parent!=files {return Err("Restore is only available for items directly inside your Trash".into());}
    let name=source.file_name().ok_or("Missing Trash item name")?;
    let source=files.join(name);
    fs::symlink_metadata(&source).map_err(|e|format!("Trashed item is unavailable: {e}"))?;
    let mut metadata_name=name.to_os_string();metadata_name.push(".trashinfo");let metadata_path=info.join(metadata_name);
    let fd=rustix::fs::open(&metadata_path,rustix::fs::OFlags::RDONLY|rustix::fs::OFlags::NOFOLLOW|rustix::fs::OFlags::NONBLOCK|rustix::fs::OFlags::CLOEXEC,rustix::fs::Mode::empty()).map_err(|e|format!("Cannot open Trash metadata: {e}"))?;
    let metadata=File::from(fd);let attributes=metadata.metadata().map_err(|e|e.to_string())?;
    if !attributes.is_file() || attributes.uid()!=rustix::process::getuid().as_raw() || attributes.permissions().mode()&0o077!=0 {return Err("Trash metadata must be a private, owned regular file".into());}
    let mut bytes=Vec::new();metadata.take(16385).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()>16384 {return Err("Trash metadata exceeds the 16 KiB limit".into());}
    let mut lines=bytes.split(|&b|b==b'\n');
    if lines.next().map(|line|line.strip_suffix(b"\r").unwrap_or(line))!=Some(&b"[Trash Info]"[..]) {return Err("Invalid Trash metadata header".into());}
    let mut original=None;
    for line in lines {
        let line=line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"[") {break;}
        if let Some(path)=line.strip_prefix(b"Path=") {if original.is_some() {return Err("Ambiguous Trash metadata path".into());}original=Some(decode_trash_path(path)?);}
    }
    let original=original.ok_or("Trash metadata is missing the original path")?;
    Ok((source,metadata_path,original))
}
fn restore_at(source:&Path,root:&Path,cancelled:&AtomicBool)->Result<Completed,String> {
    restore_checked(source,root,cancelled,&Identity::read(source)?)
}
fn restore_checked(source:&Path,root:&Path,cancelled:&AtomicBool,expected:&Identity)->Result<Completed,String> {
    check(cancelled)?;
    let (source,metadata_path,original)=read_trash_entry(source,root)?;
    if !original.parent().ok_or("Missing original parent")?.is_dir() {return Err("The original parent folder no longer exists; restore it first".into());}
    check(cancelled)?;rename_checked(&source,&original,expected)?;
    let message=if fs::remove_file(&metadata_path).is_ok() {"Item restored from Trash"} else {"Item restored; old Trash metadata could not be removed"};
    let identity=expected.clone().capture_tree(&original,cancelled);
    Ok(done(original,message,identity))
}

fn trash_original_name_at(source:&Path,root:&Path)->Option<std::ffi::OsString> {
    let (_,_,original)=read_trash_entry(source,root).ok()?;
    original.file_name().map(|name|name.to_os_string())
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::fs::symlink};
    fn run(op: Operation) -> Result<Completed,String> { execute(op, &AtomicBool::new(false), &AtomicU64::new(0)) }
    #[test]
    fn creates_renames_copies_and_moves_without_overwriting() {
        let t = tempfile::tempdir().unwrap(); let p = t.path();
        run(Operation::CreateFolder {parent:p.into(), name:"a".into()}).unwrap();
        fs::write(p.join("a/f"), b"contents").unwrap();
        run(Operation::Rename {source:p.join("a"), name:"b".into()}).unwrap();
        fs::create_dir(p.join("out")).unwrap();
        run(Operation::Copy {source:p.join("b"), directory:p.join("out"), conflict: Conflict::Ask}).unwrap();
        assert_eq!(fs::read(p.join("out/b/f")).unwrap(), b"contents");
        assert!(run(Operation::Move {source:p.join("b"), directory:p.join("out"), conflict: Conflict::Ask}).is_err());
        assert!(p.join("b/f").exists());
        fs::create_dir(p.join("other")).unwrap();
        run(Operation::Move {source:p.join("b"), directory:p.join("other"), conflict: Conflict::Ask}).unwrap();
        assert!(!p.join("b").exists());
    }
    #[test]
    fn conflicts_keep_both_skip_or_replace_and_each_can_be_undone() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("trash");
        let p = home.path();
        fs::create_dir(p.join("in")).unwrap(); fs::create_dir(p.join("out")).unwrap();
        fs::write(p.join("in/report.pdf"), b"new").unwrap(); fs::write(p.join("out/report.pdf"), b"old").unwrap();
        let copy = |conflict| execute(Operation::Copy { source: p.join("in/report.pdf"), directory: p.join("out"), conflict }, &AtomicBool::new(false), &AtomicU64::new(0));
        assert!(copy(Conflict::Ask).is_err());
        let both = copy(Conflict::KeepBoth).unwrap();
        assert_eq!(both.path, fs::canonicalize(p.join("out")).unwrap().join("report (2).pdf"));
        assert!(copy(Conflict::Skip).unwrap().skipped);
        assert_eq!(fs::read(p.join("out/report.pdf")).unwrap(), b"old");
        assert_eq!(free_name(&p.join("out"), std::ffi::OsStr::new("report.pdf")), p.join("out/report (3).pdf"));
        assert_eq!(free_name(&p.join("out"), std::ffi::OsStr::new(".bashrc")), p.join("out/.bashrc"));
        fs::write(p.join("out/.bashrc"), b"").unwrap();
        assert_eq!(free_name(&p.join("out"), std::ffi::OsStr::new(".bashrc")), p.join("out/.bashrc (2)"));
        // Replacing sends the old one to Trash, and undoing brings it back.
        let operation = Operation::Copy { source: p.join("in/report.pdf"), directory: p.join("out"), conflict: Conflict::Replace };
        let target = fs::canonicalize(p.join("out")).unwrap().join("report.pdf");
        let incoming=p.join("in/staged-copy"); fs::copy(p.join("in/report.pdf"),&incoming).unwrap();
        let replaced=publish_replacement(&incoming,&p.join("in/report.pdf"),&target,&root,&AtomicBool::new(false),
            "Copied",Identity::read(&incoming).unwrap()).unwrap();
        let Operation::Undo {expected,target:UndoTarget::Replace {backup,previous,original:None},..} =
            reverse(&operation,&replaced).pop().unwrap() else {panic!("expected replace undo")};
        assert_eq!(fs::read(&target).unwrap(),b"new");
        undo_replacement(&target,&expected,&backup,&previous,None,&root,&AtomicBool::new(false)).unwrap();
        assert_eq!(fs::read(&target).unwrap(),b"old");
        assert_eq!(fs::read(backup).unwrap(),b"new");
        let moved = run(Operation::Move {source:both.path.clone(),directory:p.join("in"),conflict:Conflict::KeepBoth}).unwrap();
        let undo = reverse(&Operation::Move {source:both.path.clone(),directory:p.join("in"),conflict:Conflict::KeepBoth},&moved);
        run(undo.into_iter().next().unwrap()).unwrap();
        assert_eq!(fs::read(&both.path).unwrap(), b"new");
        assert!(reverse(&operation, &skipped(p.join("x"))).is_empty());
    }
    #[test]
    fn replace_rejects_missing_or_cancelled_source_and_keeps_the_destination() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("missing");
        let target=dir.path().join("existing");
        let root=dir.path().join("trash");
        fs::write(&target,b"keep").unwrap();
        fs::write(&source,b"incoming").unwrap();
        let id=Identity::read(&source).unwrap();
        let cancel=AtomicBool::new(true);
        assert!(publish_replacement(&source,&source,&target,&root,&cancel,"moved",id.clone()).is_err());
        assert_eq!(fs::read(&source).unwrap(),b"incoming");
        fs::rename(&source,dir.path().join("renamed")).unwrap();
        assert!(publish_replacement(&source,&source,&target,&root,&AtomicBool::new(false),"moved",id).is_err());
        assert_eq!(fs::read(&target).unwrap(),b"keep");
    }

    #[test]
    fn cross_device_exchange_returns_the_incoming_item_and_preserves_the_destination() {
        let dir=tempfile::tempdir().unwrap();
        let Ok(remote)=tempfile::tempdir_in("/dev/shm") else {return};
        if dir.path().metadata().unwrap().dev()==remote.path().metadata().unwrap().dev() {return;}
        let source=dir.path().join("report");
        let target=remote.path().join("report");
        let root=dir.path().join("trash");
        fs::write(&source,b"incoming").unwrap();
        fs::write(&target,b"old").unwrap();
        let id=Identity::read(&source).unwrap();
        assert!(publish_replacement(&source,&source,&target,&root,&AtomicBool::new(false),"Moved",id).is_err());
        assert_eq!(fs::read(&source).unwrap(),b"incoming");
        assert_eq!(fs::read(&target).unwrap(),b"old");
        assert_eq!(fs::read_dir(root.join("files")).unwrap().count(),0);
        assert_eq!(fs::read_dir(root.join("info")).unwrap().count(),0);
    }

    #[test]
    fn undo_refuses_a_new_file_at_the_old_name_and_an_edited_copy() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("report");
        let destination=dir.path().join("out");fs::create_dir(&destination).unwrap();
        fs::write(&source,b"first").unwrap();
        let copy=Operation::Copy{source,directory:destination,conflict:Conflict::Ask};
        let made=run(copy.clone()).unwrap();
        let undo=reverse(&copy,&made).pop().unwrap();
        let moved=dir.path().join("moved original copy");
        fs::rename(&made.path,&moved).unwrap();fs::write(&made.path,b"other").unwrap();
        assert!(run(undo.clone()).is_err());
        assert_eq!(fs::read(&made.path).unwrap(),b"other");
        fs::remove_file(&made.path).unwrap();fs::rename(&moved,&made.path).unwrap();
        fs::write(&made.path,b"edited in place").unwrap();
        assert!(run(undo).is_err());
        assert_eq!(fs::read(&made.path).unwrap(),b"edited in place");
    }

    #[test]
    fn undo_copy_and_extract_refuse_nested_edits_even_if_the_top_directory_is_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let nested = project.join("sub/edited.txt");
        fs::create_dir_all(nested.parent().unwrap()).unwrap();
        fs::write(&nested, b"first").unwrap();
        let out = dir.path().join("out");
        fs::create_dir(&out).unwrap();
        let archive = out.join("dataset.tar.gz");
        let made = run(Operation::Compress {sources: vec![project.clone()], archive: dir.path().join("dataset.tar.gz")}).unwrap();
        fs::rename(made.path,&archive).unwrap();
        let copied_to = dir.path().join("copied");
        fs::create_dir(&copied_to).unwrap();
        for operation in [Operation::Copy {source: project, directory: copied_to, conflict: Conflict::Ask},
                          Operation::Extract {archive}] {
            let made = run(operation.clone()).unwrap();
            let undo = reverse(&operation,&made).pop().unwrap();
            let identity = Identity::read(&made.path).unwrap();
            let edited = made.path.join("sub/edited.txt");
            fs::write(&edited,b"other").unwrap();
            // This is the case the old top-level metadata check could not see.
            assert!(identity.verify(&made.path).is_ok());
            assert!(run(undo).err().unwrap().contains("have changed"));
            assert_eq!(fs::read(edited).unwrap(),b"other");
        }
    }

    #[test]
    fn undo_replace_checks_nested_edits_on_both_sides_before_exchanging() {
        for edit_backup in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let incoming = dir.path().join("incoming");
            let target = dir.path().join("existing");
            let root = dir.path().join("trash");
            for path in [&incoming,&target] { fs::create_dir_all(path.join("sub")).unwrap(); }
            fs::write(incoming.join("sub/page"),"new").unwrap();
            fs::write(target.join("sub/page"),"old").unwrap();
            let cancel = AtomicBool::new(false);
            let made = publish_replacement(&incoming,&incoming,&target,&root,&cancel,"replace",Identity::read(&incoming).unwrap()).unwrap();
            let (backup,previous) = made.replaced.as_ref().unwrap();
            let edited = if edit_backup {backup} else {&target};
            fs::write(edited.join("sub/page"),"changed").unwrap();
            let result = undo_replacement(&target,made.identity.as_ref().unwrap(),backup,previous,None,&root,&cancel);
            assert!(result.err().unwrap().contains("have changed"));
            assert_eq!(fs::read_to_string(target.join("sub/page")).unwrap(),if edit_backup {"new"} else {"changed"});
            assert_eq!(fs::read_to_string(backup.join("sub/page")).unwrap(),if edit_backup {"changed"} else {"old"});
        }
    }

    #[test]
    fn folders_over_the_undo_budget_remain_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("large");
        fs::create_dir(&path).unwrap();
        File::create(path.join("sparse")).unwrap().set_len(64*1024*1024+1).unwrap();
        let cancel = AtomicBool::new(false);
        let expected = Identity::read(&path).unwrap().capture_tree(&path,&cancel);
        let undo = Operation::Undo {source:path.clone(),expected,target:UndoTarget::Trash};
        assert!(run(undo).err().unwrap().contains("64 MiB"));
        assert!(path.join("sparse").exists());
    }

    #[test]
    fn undo_move_replace_preserves_occupied_or_missing_inputs_and_returns_both_items() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("source");let target=dir.path().join("target");let root=dir.path().join("trash");
        fs::write(&source,b"new").unwrap();fs::write(&target,b"old").unwrap();
        let id=Identity::read(&source).unwrap();
        let cancel=AtomicBool::new(false);
        let made=publish_replacement(&source,&source,&target,&root,&cancel,"moved",id.clone()).unwrap();
        let (backup,old)=made.replaced.unwrap();
        fs::write(&source,b"new occupant").unwrap();
        assert!(undo_replacement(&target,&id,&backup,&old,Some(&source),&root,&cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(),b"new");assert_eq!(fs::read(&source).unwrap(),b"new occupant");
        fs::remove_file(&source).unwrap();
        let elsewhere=dir.path().join("elsewhere");
        fs::rename(&backup,&elsewhere).unwrap();
        assert!(undo_replacement(&target,&id,&backup,&old,Some(&source),&root,&cancel).is_err());
        assert_eq!(fs::read(&target).unwrap(),b"new");assert!(!source.exists());
        fs::rename(&elsewhere,&backup).unwrap();
        undo_replacement(&target,&id,&backup,&old,Some(&source),&root,&cancel).unwrap();
        assert_eq!(fs::read(&target).unwrap(),b"old");assert_eq!(fs::read(&source).unwrap(),b"new");
    }

    #[test]
    fn copies_directory_modes_and_cleans_read_only_staging_on_conflict() {
        let dir=tempfile::tempdir().unwrap();
        let source=dir.path().join("shared");let output=dir.path().join("out");
        fs::create_dir_all(source.join("readonly")).unwrap();fs::create_dir(&output).unwrap();
        fs::write(source.join("readonly/file"),b"content").unwrap();
        fs::set_permissions(&source,fs::Permissions::from_mode(0o750)).unwrap();
        fs::set_permissions(source.join("readonly"),fs::Permissions::from_mode(0o555)).unwrap();
        let copy=|conflict|run(Operation::Copy{source:source.clone(),directory:output.clone(),conflict});
        let made=copy(Conflict::Ask).unwrap();
        assert_eq!(made.path.metadata().unwrap().mode() & 0o777,0o750);
        assert_eq!(made.path.join("readonly").metadata().unwrap().mode() & 0o777,0o555);
        assert!(copy(Conflict::Skip).unwrap().skipped);
        assert_eq!(fs::read_dir(&output).unwrap().count(),1);
        for folder in [&source,&made.path] {fs::set_permissions(folder.join("readonly"),fs::Permissions::from_mode(0o700)).unwrap();}
    }

    #[test]
    fn archivers_can_report_more_than_a_pipeful_and_keep_the_last_diagnostic() {
        let cancelled=std::sync::Arc::new(AtomicBool::new(false));
        let signal=cancelled.clone();
        let (tx,rx)=std::sync::mpsc::channel();
        let worker=std::thread::spawn(move||{
            let mut writer=std::process::Command::new("sh");
            writer.args(["-c","head -c 4194304 /dev/zero >&2; printf '\\nfixture final diagnostic\\n' >&2; exit 9"]);
            let _=tx.send(run_tool(writer,&signal));
        });
        let result=rx.recv_timeout(std::time::Duration::from_secs(8));
        cancelled.store(true,Ordering::Relaxed);
        worker.join().unwrap();
        assert_eq!(result.unwrap(),Err("sh: fixture final diagnostic".into()));
    }

    #[test]
    fn compress_then_extract_round_trips_and_never_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        fs::create_dir(p.join("photos")).unwrap(); fs::write(p.join("photos/a.txt"), b"A").unwrap(); fs::write(p.join("b.txt"), b"B").unwrap();
        let run = |op| execute(op, &AtomicBool::new(false), &AtomicU64::new(0));
        for name in ["pack.zip", "pack.tar.gz"] {
            let made = run(Operation::Compress { sources: vec![p.join("photos"), p.join("b.txt")], archive: p.join(name) }).unwrap();
            assert_eq!(made.path, p.join(name));
            let out = run(Operation::Extract { archive: made.path.clone() }).unwrap();
            assert_eq!(out.path, p.join("pack"), "several items come out in a folder named for the archive");
            assert_eq!(fs::read(out.path.join("photos/a.txt")).unwrap(), b"A");
            assert_eq!(fs::read(out.path.join("b.txt")).unwrap(), b"B");
            fs::remove_dir_all(&out.path).unwrap();
        }
        let again = run(Operation::Compress { sources: vec![p.join("b.txt")], archive: p.join("pack.zip") }).unwrap();
        assert_eq!(again.path, p.join("pack (2).zip"), "an archive never replaces one already there");
        let single = run(Operation::Compress { sources: vec![p.join("photos")], archive: p.join("photos.tar.gz") }).unwrap();
        fs::rename(p.join("photos"), p.join("photos-original")).unwrap();
        assert_eq!(run(Operation::Extract { archive: single.path }).unwrap().path, p.join("photos"), "one folder inside comes out as itself");
        assert_eq!(Archive::stem(Path::new("x.Tar.GZ")), "x");
        assert!(run(Operation::Compress { sources: vec![p.join("b.txt")], archive: p.join("sub/x.zip") }).is_err());
        assert!(!fs::read_dir(p).unwrap().flatten().any(|e| e.file_name().to_string_lossy().starts_with(".desui-")), "no staging is left behind");
    }
    #[test]
    fn rejects_unsafe_names_conflicts_aliases_and_cancellation() {
        let t=tempfile::tempdir().unwrap(); let p=t.path();
        for name in ["", ".", "..", "a/b", "a\0b"] { assert!(run(Operation::CreateFolder {parent:p.into(),name:name.into()}).is_err()); }
        fs::create_dir(p.join("a")).unwrap(); symlink(p.join("a"),p.join("alias")).unwrap();
        assert!(run(Operation::Copy {source:p.join("a"),directory:p.join("alias"), conflict: Conflict::Ask}).is_err());
        fs::write(p.join("f"),b"x").unwrap(); symlink(p.join("missing"),p.join("taken")).unwrap();
        assert!(run(Operation::Rename {source:p.join("f"),name:"taken".into()}).is_err());
        assert_eq!(fs::read(p.join("f")).unwrap(),b"x");
        assert!(execute(Operation::Copy {source:p.join("f"),directory:p.into(), conflict: Conflict::Ask},&AtomicBool::new(true),&AtomicU64::new(0)).is_err());
    }
    #[test]
    fn copy_preserves_symlinks_without_following_them() {
        let t=tempfile::tempdir().unwrap(); let p=t.path(); fs::create_dir(p.join("a")).unwrap(); fs::create_dir(p.join("out")).unwrap();
        symlink("../missing",p.join("a/link")).unwrap();
        run(Operation::Copy {source:p.join("a"),directory:p.join("out"), conflict: Conflict::Ask}).unwrap();
        assert_eq!(fs::read_link(p.join("out/a/link")).unwrap(),PathBuf::from("../missing"));
    }
    #[test]
    fn trash_is_recoverable_and_metadata_failure_preserves_source() {
        let t=tempfile::tempdir().unwrap(); let p=t.path(); let source=p.join("a b");
        fs::write(&source,b"precious").unwrap();
        fs::write(p.join("blocked"),b"x").unwrap();
        assert!(trash_at(&source,&p.join("blocked"),&AtomicBool::new(false)).is_err());
        assert!(source.exists());
        let done=trash_at(&source,&p.join("trash"),&AtomicBool::new(false)).unwrap();
        assert!(!source.exists()); assert_eq!(fs::read(&done.path).unwrap(),b"precious");
        let info=fs::read_dir(p.join("trash/info")).unwrap().next().unwrap().unwrap().path();
        let metadata=fs::read_to_string(info).unwrap(); assert!(metadata.contains("a%20b")); assert!(metadata.contains("DeletionDate="));
    }

    #[test]
    fn unsupported_pipe_leaves_no_partial_copy_and_progress_counts_bytes() {
        let t=tempfile::tempdir().unwrap();let p=t.path();fs::create_dir(p.join("out")).unwrap();
        rustix::fs::mknodat(rustix::fs::CWD,p.join("pipe"),rustix::fs::FileType::Fifo,rustix::fs::Mode::RUSR|rustix::fs::Mode::WUSR,0).unwrap();
        assert!(run(Operation::Copy {source:p.join("pipe"),directory:p.join("out"), conflict: Conflict::Ask}).is_err());
        assert_eq!(fs::read_dir(p.join("out")).unwrap().count(),0);
        let source=p.join(std::ffi::OsStr::from_bytes(b"native-\xff"));fs::write(&source,vec![42;150000]).unwrap();let progress=AtomicU64::new(0);
        let result=execute(Operation::Copy {source,directory:p.join("out"), conflict: Conflict::Ask},&AtomicBool::new(false),&progress).unwrap();
        assert_eq!(progress.load(Ordering::Relaxed),150000);assert_eq!(fs::metadata(result.path).unwrap().len(),150000);
    }

    #[test]
    fn excessive_depth_cleans_staging_without_touching_source() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let source=p.join("deep");fs::create_dir(&source).unwrap();fs::create_dir(p.join("out")).unwrap();
        let mut current=source.clone();for _ in 0..130 {current=current.join("d");fs::create_dir(&current).unwrap();}
        fs::write(current.join("leaf"),b"keep").unwrap();
        assert!(run(Operation::Copy {source,directory:p.join("out"), conflict: Conflict::Ask}).is_err());
        assert_eq!(fs::read(current.join("leaf")).unwrap(),b"keep");assert_eq!(fs::read_dir(p.join("out")).unwrap().count(),0);
    }

    #[test]
    fn restore_round_trips_native_path_and_preserves_conflicts() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let root=p.join("trash");
        let source=p.join(std::ffi::OsStr::from_bytes(b"original-\xff"));fs::write(&source,b"recover me").unwrap();
        let trashed=trash_at(&source,&root,&AtomicBool::new(false)).unwrap().path;
        fs::write(&source,b"new file").unwrap();
        assert!(restore_at(&trashed,&root,&AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&source).unwrap(),b"new file");assert_eq!(fs::read(&trashed).unwrap(),b"recover me");assert_eq!(fs::read_dir(root.join("info")).unwrap().count(),1);
        fs::remove_file(&source).unwrap();
        let restored=restore_at(&trashed,&root,&AtomicBool::new(false)).unwrap();
        assert_eq!(restored.path,source);assert_eq!(fs::read(source).unwrap(),b"recover me");assert!(!trashed.exists());assert_eq!(fs::read_dir(root.join("info")).unwrap().count(),0);
    }
    #[test]
    fn restore_rejects_outside_items_and_bad_metadata_and_missing_parent() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let root=p.join("trash");let parent=p.join("parent");fs::create_dir(&parent).unwrap();let source=parent.join("f");fs::write(&source,b"preserved").unwrap();
        let trashed=trash_at(&source,&root,&AtomicBool::new(false)).unwrap().path;
        let info=fs::read_dir(root.join("info")).unwrap().next().unwrap().unwrap().path();let original=fs::read(&info).unwrap();
        let outside=p.join("outside");fs::write(&outside,b"outside").unwrap();
        assert!(restore_at(&outside,&root,&AtomicBool::new(false)).is_err());
        for metadata in [b"[Trash Info]\nPath=/\n".to_vec(),b"[Trash Info]\nPath=%XX\n".to_vec(),vec![b'x';16385]] {
            fs::write(&info,metadata).unwrap();assert!(restore_at(&trashed,&root,&AtomicBool::new(false)).is_err());assert!(trashed.exists());assert!(info.exists());
        }
        fs::write(&info,original).unwrap();fs::remove_dir(&parent).unwrap();
        assert!(restore_at(&trashed,&root,&AtomicBool::new(false)).is_err());assert!(trashed.exists());assert!(info.exists());assert!(!parent.exists());
    }

    #[test]
    fn restore_preserves_dangling_links_and_rejects_metadata_symlinks() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let root=p.join("trash");let original=p.join("link");symlink("missing",&original).unwrap();
        let trashed=trash_at(&original,&root,&AtomicBool::new(false)).unwrap().path;
        let info=fs::read_dir(root.join("info")).unwrap().next().unwrap().unwrap().path();let bytes=fs::read(&info).unwrap();let external=p.join("external-info");fs::write(&external,&bytes).unwrap();fs::remove_file(&info).unwrap();symlink(&external,&info).unwrap();
        assert!(restore_at(&trashed,&root,&AtomicBool::new(false)).is_err());assert!(fs::symlink_metadata(&trashed).unwrap().file_type().is_symlink());
        fs::remove_file(&info).unwrap();fs::write(&info,&bytes).unwrap();fs::set_permissions(&info,fs::Permissions::from_mode(0o600)).unwrap();
        symlink("also-missing",&original).unwrap();assert!(restore_at(&trashed,&root,&AtomicBool::new(false)).is_err());assert!(info.exists());fs::remove_file(&original).unwrap();
        assert!(restore_at(&trashed,&root,&AtomicBool::new(true)).is_err());assert!(info.exists());
        restore_at(&trashed,&root,&AtomicBool::new(false)).unwrap();assert_eq!(fs::read_link(&original).unwrap(),PathBuf::from("missing"));assert!(!info.exists());
    }

    #[test]
    fn trash_display_name_preserves_bytes_without_mutating_or_accepting_unsafe_metadata() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let root=p.join("trash");let name=std::ffi::OsStr::from_bytes(b"real-name-\xff");let source=p.join(name);fs::write(&source,b"keep").unwrap();
        let trashed=trash_at(&source,&root,&AtomicBool::new(false)).unwrap().path;let info=fs::read_dir(root.join("info")).unwrap().next().unwrap().unwrap().path();let bytes=fs::read(&info).unwrap();
        assert_eq!(trash_original_name_at(&trashed,&root),Some(name.to_os_string()));assert_eq!(fs::read(&info).unwrap(),bytes);assert_eq!(fs::read(&trashed).unwrap(),b"keep");
        let outside=p.join("outside");fs::write(&outside,b"outside").unwrap();assert_eq!(trash_original_name_at(&outside,&root),None);
        for metadata in [b"[Trash Info]\nPath=relative\n".to_vec(),b"[Trash Info]\nPath=/a/../unsafe\n".to_vec(),b"[Trash Info]\nPath=%XX\n".to_vec(),vec![b'x';16385]] {fs::write(&info,metadata).unwrap();assert_eq!(trash_original_name_at(&trashed,&root),None);assert!(trashed.exists());}
    }

    #[test]
    fn trash_rejects_own_service_folders_contents_and_ancestors() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let container=p.join("container");fs::create_dir(&container).unwrap();let root=container.join("trash");let source=p.join("precious");fs::write(&source,b"recover").unwrap();
        let item=trash_at(&source,&root,&AtomicBool::new(false)).unwrap().path;
        let info=fs::read_dir(root.join("info")).unwrap().next().unwrap().unwrap().path();let record=fs::read(&info).unwrap();
        for forbidden in [root.join("info"),root.join("files"),root.clone(),container.clone(),item.clone(),info.clone()] {
            assert!(trash_at(&forbidden,&root,&AtomicBool::new(false)).is_err(),"must reject {}",forbidden.display());
            assert_eq!(fs::read(&item).unwrap(),b"recover");assert_eq!(fs::read(&info).unwrap(),record);assert_eq!(fs::read_dir(root.join("info")).unwrap().count(),1);
        }
        let alias=p.join("container-alias");symlink(&container,&alias).unwrap();assert!(trash_at(&alias.join("trash/files"),&root,&AtomicBool::new(false)).is_err());
        assert_eq!(fs::read(&info).unwrap(),record);
    }
    #[test]
    fn trashing_symlink_to_trash_preserves_target_and_records() {
        let t=tempfile::tempdir().unwrap();let p=t.path();let root=p.join("trash");let source=p.join("original");fs::write(&source,b"keep").unwrap();let item=trash_at(&source,&root,&AtomicBool::new(false)).unwrap().path;
        let link=p.join("shortcut");symlink(&root,&link).unwrap();let moved=trash_at(&link,&root,&AtomicBool::new(false)).unwrap().path;
        assert_eq!(fs::read_link(moved).unwrap(),root);assert_eq!(fs::read(item).unwrap(),b"keep");assert_eq!(fs::read_dir(root.join("info")).unwrap().count(),2);
    }

}
