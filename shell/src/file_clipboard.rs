//! A per-desktop file selection shared by the shell and standalone Files processes.
//! Atomic publication lets readers observe a full selection. Writers serialize updates
//! and a completed cut can consume only the generation that started its transfer.
use crate::file_ops::{Completed, FileStamp, Identity, Operation, UndoTarget};
use crate::files::Clipboard;
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{self, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const MAX_BYTES: usize = 8 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;
const POLL: Duration = Duration::from_millis(350);

#[derive(Serialize, Deserialize)]
struct Entry {
    // JSON strings cannot represent every Unix filename.
    path64: String,
    stamp: FileStamp,
}
impl Entry {
    fn path(&self) -> Result<PathBuf, String> {
        let bytes = STANDARD.decode(&self.path64).map_err(|e| e.to_string())?;
        let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
        if path.is_absolute() { Ok(path) } else { Err("Invalid file clipboard path".into()) }
    }
}
#[derive(Serialize, Deserialize)]
struct Record {
    generation: String,
    cut: bool,
    items: Vec<Entry>,
}
pub struct SharedClipboard {
    dir: PathBuf,
    checked: Option<Instant>,
    revision: Option<(u64, i64, i64)>,
    selection: Option<Clipboard>,
    generation: Option<String>,
}
impl Default for SharedClipboard {
    fn default() -> Self {
        let mut session = DefaultHasher::new();
        des_common::control::socket_path().hash(&mut session);
        let parent = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
        Self::at(parent.join(format!("des-ui-files-{}-{:016x}", rustix::process::geteuid().as_raw(), session.finish())))
    }
}
impl SharedClipboard {
    fn at(dir: PathBuf) -> Self {
        Self {dir, checked: None, revision: None, selection: None, generation: None}
    }
    fn data(&self) -> PathBuf { self.dir.join("selection") }

    fn prepare_dir(&self) -> Result<(), String> {
        match fs::DirBuilder::new().mode(0o700).create(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            other => other.map_err(|e| e.to_string())?,
        }
        self.check_dir()
    }
    fn check_dir(&self) -> Result<(), String> {
        let meta = self.dir.symlink_metadata().map_err(|e| e.to_string())?;
        if meta.is_dir() && meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o077 == 0 {
            Ok(())
        } else { Err("File clipboard directory is not private".into()) }
    }
    fn lock(&self) -> Result<File, String> {
        self.prepare_dir()?;
        let file = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32).open(self.dir.join("lock")).map_err(|e| e.to_string())?;
        rustix::fs::flock(&file, rustix::fs::FlockOperation::LockExclusive).map_err(|e| e.to_string())?;
        Ok(file)
    }
    fn read(&self) -> Result<Option<Record>, String> {
        self.check_dir()?;
        let file = match OpenOptions::new().read(true).custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32).open(self.data()) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            other => other.map_err(|e| e.to_string())?,
        };
        if file.metadata().map_err(|e| e.to_string())?.len() > MAX_BYTES as u64 { return Err("File clipboard is too large".into()); }
        let record: Record = serde_json::from_reader(file.take(MAX_BYTES as u64 + 1)).map_err(|e| e.to_string())?;
        if record.items.len() > MAX_ITEMS { return Err("Too many file clipboard items".into()); }
        Ok(Some(record))
    }
    fn write(&self, record: &Record) -> Result<(), String> {
        let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
        if bytes.len() > MAX_BYTES { return Err("File selection exceeds the clipboard size limit".into()); }
        let mut temp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|e| e.to_string())?;
        temp.write_all(&bytes).map_err(|e| e.to_string())?;
        temp.persist(self.data()).map_err(|e| e.to_string())?;
        Ok(())
    }
    pub fn snapshot(&mut self, ctx: &eframe::egui::Context) -> Option<Clipboard> {
        ctx.request_repaint_after(POLL);
        if self.checked.is_none_or(|at| at.elapsed() >= POLL) {
            self.checked = Some(Instant::now());
            let revision = self.data().symlink_metadata().ok().map(|m| (m.ino(), m.ctime(), m.ctime_nsec()));
            if self.revision != revision {
                self.revision = revision;
                self.selection = None;
                self.generation = None;
                if let Ok(Some(record)) = self.read() {
                    if let Ok(sources) = record.items.iter().map(Entry::path).collect::<Result<Vec<_>, _>>() {
                        if !sources.is_empty() {
                            self.selection = Some(Clipboard { sources, cut: record.cut });
                            self.generation = Some(record.generation);
                        }
                    }
                }
            }
        }
        self.selection.clone()
    }
    pub fn set(&mut self, selection: Clipboard) -> Result<(), String> {
        if selection.sources.len() > MAX_ITEMS { return Err("Too many selected files".into()); }
        let items = selection.sources.iter().map(|path| Ok(Entry {
            path64: STANDARD.encode(path.as_os_str().as_bytes()),
            stamp: Identity::read(path)?.stamp().clone(),
        })).collect::<Result<Vec<_>, String>>()?;
        let _lock = self.lock()?;
        let generation = fs::read_to_string("/proc/sys/kernel/random/uuid").map_err(|e| e.to_string())?.trim().to_owned();
        self.write(&Record {generation, cut: selection.cut, items})?;
        self.checked = None;
        Ok(())
    }
    pub fn paste(&self, directory: &Path) -> Result<Vec<Operation>, String> {
        let record = self.read()?.ok_or("File clipboard is empty")?;
        if Some(&record.generation) != self.generation.as_ref() {
            return Err("File selection changed in another window. Use Paste again.".into());
        }
        record.items.into_iter().map(|item| {
            let source = item.path()?;
            let expected = Identity::read(&source).map_err(|_| format!("{} is no longer available", source.display()))?;
            if expected.stamp() != &item.stamp { return Err(format!("{} changed after it was copied or cut", source.display())); }
            let directory = directory.to_owned();
            let operation = if record.cut { Operation::Move {source, directory, conflict: Default::default()} }
                            else { Operation::Copy {source, directory, conflict: Default::default()} };
            Ok(Operation::Paste {operation: Box::new(operation), expected, generation: record.generation.clone()})
        }).collect()
    }
    pub fn finished(&mut self, operation: &Operation, completed: &Completed) -> Result<(), String> {
        if completed.skipped || !self.data().exists() { return Ok(()); }
        let (source, follow) = match operation.inner() {
            Operation::Rename {source, ..} | Operation::Restore {source} => (source, true),
            Operation::Trash {source} | Operation::Move {source, ..} => (source, false),
            Operation::Undo {source, target, ..} => (source, matches!(target, UndoTarget::Restore | UndoTarget::Relocate(_) | UndoTarget::Replace {original: Some(_), ..})),
            _ => return Ok(()),
        };
        let _lock = self.lock()?;
        let Some(mut record) = self.read()? else { return Ok(()) };
        if let Operation::Paste {generation, ..} = operation {
            if *generation != record.generation { return Ok(()); }
        }
        let Some(identity) = completed.identity.as_ref() else { return Ok(()) };
        let Some(i) = record.items.iter().position(|e| e.path().as_ref() == Ok(source) && e.stamp.same_after_rename(identity.stamp())) else { return Ok(()) };
        if follow {
            let now = Identity::read(&completed.path)?;
            if now != *identity { return Err("The file clipboard target changed during the transfer".into()); }
            record.items[i] = Entry {path64: STANDARD.encode(completed.path.as_os_str().as_bytes()), stamp: now.stamp().clone()};
        } else { record.items.remove(i); }
        self.write(&record)?;
        self.checked = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_ops;
    use std::sync::atomic::{AtomicBool, AtomicU64};

    fn selection(source: &Path, cut: bool) -> Clipboard {
        Clipboard {sources: vec![source.into()], cut}
    }
    fn run(operation: &Operation) -> Result<Completed, String> {
        file_ops::execute(operation.clone(), &AtomicBool::new(false), &AtomicU64::new(0))
    }
    fn refresh(clipboard: &mut SharedClipboard) -> Option<Clipboard> {
        clipboard.checked = None;
        clipboard.snapshot(&Default::default())
    }
    #[test]
    fn file_clipboard_copies_and_cuts_across_independent_windows() {
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("out");
        fs::create_dir(&folder).unwrap();
        let source = temp.path().join(std::ffi::OsString::from_vec(b"raw\xff".to_vec()));
        fs::write(&source,b"sample").unwrap();
        let dir = temp.path().join("clipboard");
        let mut one = SharedClipboard::at(dir.clone());
        let mut two = SharedClipboard::at(dir.clone());
        one.set(selection(&source,false)).unwrap();
        assert_eq!(refresh(&mut two), Some(selection(&source,false)));
        let copy = two.paste(&folder).unwrap().pop().unwrap();
        let copied = run(&copy).unwrap();
        two.finished(&copy,&copied).unwrap();
        assert_eq!(fs::read(&copied.path).unwrap(), b"sample");
        assert_eq!(refresh(&mut one),Some(selection(&source,false)));
        fs::remove_file(&copied.path).unwrap();

        two.set(selection(&source,true)).unwrap();
        assert_eq!(refresh(&mut one),Some(selection(&source,true)));
        refresh(&mut two);
        let move_a = one.paste(&folder).unwrap().pop().unwrap();
        let move_b = two.paste(&folder).unwrap().pop().unwrap();
        let moved = run(&move_a).unwrap();
        fs::write(&source,b"different").unwrap();
        assert!(run(&move_b).is_err());
        one.finished(&move_a,&moved).unwrap();
        assert_eq!(refresh(&mut two),None);
        assert_eq!(fs::read(&source).unwrap(),b"different");
        assert_eq!(fs::read(&moved.path).unwrap(),b"sample");
        assert_eq!(dir.metadata().unwrap().mode() & 0o777,0o700);
        assert_eq!(one.data().metadata().unwrap().mode() & 0o777,0o600);
    }
    #[test]
    fn file_clipboard_old_cut_never_clears_new_selection_or_moves_a_replacement() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("clipboard");
        let mut one = SharedClipboard::at(dir.clone());
        let mut two = SharedClipboard::at(dir);
        let source = temp.path().join("book");
        let out = temp.path().join("out");
        fs::write(&source, "before").unwrap();
        fs::create_dir(&out).unwrap();
        one.set(selection(&source,true)).unwrap();
        refresh(&mut two);
        let work = two.paste(&out).unwrap().pop().unwrap();
        let moved = run(&work).unwrap();
        fs::write(&source, "after").unwrap();
        one.set(selection(&source,true)).unwrap();
        assert!(two.paste(&out).is_err(), "window hasn't seen the new selection");
        two.finished(&work,&moved).unwrap();
        assert_eq!(refresh(&mut two),Some(selection(&source,true)));
        let work = two.paste(&out).unwrap().pop().unwrap();
        fs::rename(&source,temp.path().join("held")).unwrap();
        fs::write(&source,"third").unwrap();
        assert!(run(&work).is_err());
        assert!(two.paste(&out).is_err());
        assert_eq!(fs::read_to_string(&source).unwrap(),"third");
        assert_eq!(fs::read_to_string(moved.path).unwrap(),"before");
    }
    #[test]
    fn file_clipboard_follows_the_selected_object_across_a_rename() {
        let temp = tempfile::tempdir().unwrap();
        let mut window = SharedClipboard::at(temp.path().join("clipboard"));
        let source = temp.path().join("old");
        fs::write(&source, "x").unwrap();
        window.set(selection(&source,false)).unwrap();
        let rename = Operation::Rename {source, name:"new".into()};
        let moved = run(&rename).unwrap();
        window.finished(&rename,&moved).unwrap();
        assert_eq!(refresh(&mut window),Some(selection(&moved.path,false)));
        assert_eq!(window.paste(temp.path()).unwrap().len(),1);
    }
}
