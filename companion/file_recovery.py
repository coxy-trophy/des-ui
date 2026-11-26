"""Desktop Trash entries and Des's journal of reversible moves."""

from datetime import datetime
import errno
import json
import os
from pathlib import Path
import stat
import tempfile
import threading
from urllib.parse import quote, unquote
import uuid


class RecoveryError(ValueError):
    """A local, speech-safe file recovery error."""


class Recovery:
    def __init__(self, files, state, trash_root):
        self.files = files
        self.path = state / 'file-undo.json' if state else None
        self.trash_root = trash_root
        self.lock = threading.RLock()
        self.memory = []

    def private_dir(self, folder, *, parents=False):
        folder.mkdir(mode=0o700, parents=parents, exist_ok=True)
        info = folder.lstat()
        if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise RecoveryError('Trash and file history need private folders owned by your account.')

    def verify_trash(self):
        for folder in (self.trash_root, self.trash_root / 'files', self.trash_root / 'info'):
            info = folder.lstat()
            if not stat.S_ISDIR(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
                raise RecoveryError('The existing Trash storage is not private or is a symbolic link.')

    def read_history(self):
        if self.path is None:
            return self.memory
        try:
            with self.files.directory(self.path.parent) as folder, self.files.regular(folder, self.path.name) as history:
                data = history.read(4_000_001)
        except FileNotFoundError:
            return []
        if len(data) > 4_000_000:
            raise RecoveryError('Des could not load the file undo history.')
        try:
            loaded = json.loads(data)
        except ValueError:
            raise RecoveryError('Des could not load the file undo history.') from None
        if not isinstance(loaded, list):
            raise RecoveryError('Des could not load the file undo history.')
        return loaded

    def save_history(self, history):
        if self.path is None:
            self.memory = history
            return
        self.private_dir(self.path.parent, parents=True)
        with tempfile.NamedTemporaryFile(mode='w', prefix='.file-undo-', dir=self.path.parent,
                                         delete=False, encoding='utf-8') as file:
            stage = Path(file.name)
            try:
                json.dump(history[-10:], file)
                file.flush()
                os.fsync(file.fileno())
                os.replace(stage, self.path)
            finally:
                stage.unlink(missing_ok=True)

    def record(self, group, source, target):
        try:
            info = target.lstat()
            history = self.read_history()
            if not history or history[-1]['group'] != group:
                history.append({'group':group, 'items':[]})
            history[-1]['items'].append({'source':str(source), 'target':str(target),
                                         'signature':list(self.files.signature(info))})
            self.save_history(history)
            return ''
        except (OSError, ValueError, TypeError, KeyError):
            return ' Des could not save undo information for this item.'

    def undo(self, cancel):
        history = self.read_history()
        if not history:
            return 'There are no Des moves or renames to undo.'
        group = history[-1]
        errors = []
        remaining = []
        total = len(group['items'])
        for item in reversed(group['items']):
            try:
                self.files.check_transfer(cancel)
                source = self.files.path(item['source'], resolve_leaf=False)
                target = self.files.path(item['target'], resolve_leaf=False)
                summary = self.files.transfer('move', target, str(source), cancel, exact_target=True,
                                              expected_source=tuple(item['signature']))
                if not summary.startswith('Moved '):
                    raise RecoveryError(summary)
            except (OSError, ValueError, TypeError, KeyError) as error:
                if isinstance(error, FileNotFoundError):
                    errors.append('An original folder or moved item was not found.')
                elif isinstance(error, FileExistsError):
                    errors.append('The original location already has an item.')
                else:
                    errors.append(str(error) if isinstance(error, ValueError) else 'An item could not be moved back.')
                remaining.append(item)
        if remaining:
            group['items'] = list(reversed(remaining))
        else:
            history.pop()
        self.save_history(history)
        summary = f'Undid {total - len(remaining)} of {total} moves or renames.'
        return summary + ('\n' + '\n'.join(dict.fromkeys(errors)) if errors else '')

    def trash(self, path, cancel):
        if path == Path('/') or self.trash_root.is_relative_to(path) or path.is_relative_to(self.trash_root):
            raise RecoveryError('Choose an item outside Trash and outside its parent folders.')
        self.private_dir(self.trash_root, parents=True)
        self.private_dir(self.trash_root / 'files')
        self.private_dir(self.trash_root / 'info')
        item = 'desui-' + uuid.uuid4().hex
        files = self.trash_root / 'files'
        with (self.files.directory(path.parent) as origin,
              self.files.directory(files) as destination,
              self.files.directory(self.trash_root / 'info') as info_dir):
            original = os.stat(path.name, dir_fd=origin, follow_symlinks=False)
            self.files.transfer_tree(origin, path, None, cancel)
            if self.files.signature(original) != self.files.signature(
                    os.stat(path.name, dir_fd=origin, follow_symlinks=False)):
                raise RecoveryError('The item changed while preparing to move it to Trash.')
            name = item + '.trashinfo'
            fd = os.open(name, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600, dir_fd=info_dir)
            moved = False
            try:
                with os.fdopen(fd, 'w', encoding='utf-8') as entry:
                    entry.write(f'[Trash Info]\nPath={quote(str(path), safe="/")}\n'
                                f'DeletionDate={datetime.now():%Y-%m-%dT%H:%M:%S}\n')
                    entry.flush()
                    os.fsync(entry.fileno())
                self.files.sync_directory(info_dir)
                self.files.check_transfer(cancel)
                try:
                    self.files.rename_new(origin, path.name, destination, item)
                except OSError as error:
                    if error.errno == errno.EXDEV:
                        raise RecoveryError('This item is on another drive. Its original was preserved.') from None
                    raise
                moved = True
            finally:
                if not moved:
                    os.unlink(name, dir_fd=info_dir)
        return f'Moved {path} to Trash.'

    def entries(self, query, cancel):
        try:
            self.verify_trash()
        except FileNotFoundError:
            return []
        matches = []
        query = (query or '').casefold().strip()
        with (self.files.directory(self.trash_root / 'info') as folder,
              self.files.directory(self.trash_root / 'files') as payloads):
            index = os.open('.', os.O_RDONLY | os.O_DIRECTORY, dir_fd=folder)
            try:
                with os.scandir(index) as entries:
                    for count, info in enumerate(entries):
                        self.files.check_transfer(cancel)
                        if count >= 5000:
                            break
                        if not info.name.endswith('.trashinfo') or not info.name.isprintable():
                            continue
                        try:
                            with self.files.regular(folder, info.name) as entry:
                                lines = entry.read(20_000).decode('utf-8').splitlines()
                            if not lines or lines[0] != '[Trash Info]':
                                continue
                            path = Path(unquote(next(line[5:] for line in lines if line.startswith('Path='))))
                            item = info.name.removesuffix('.trashinfo')
                            os.stat(item, dir_fd=payloads, follow_symlinks=False)
                            if (not path.is_absolute() or '..' in path.parts or not self.files.visible(path)
                                    or self.trash_root.is_relative_to(path) or path.is_relative_to(self.trash_root)):
                                continue
                            if path.name.casefold() == query or str(path).casefold() == query or item.casefold() == query:
                                matches.append((item, path, True))
                            elif query in path.name.casefold():
                                matches.append((item, path, False))
                        except (OSError, ValueError, StopIteration):
                            continue
            finally:
                os.close(index)
        matches.sort(key=lambda match: (not match[2], str(match[1]), match[0]))
        return matches

    def list_trash(self, query, cancel):
        matches = self.entries(query, cancel)
        return '\n'.join(f'{path} [Trash ID: {item}]' for item, path, _ in matches[:15]) or 'No matching items in Trash.'

    def restore(self, query, cancel):
        if not query or not query.strip():
            raise RecoveryError('Give the original name or the Trash ID of the item to restore.')
        matches = self.entries(query, cancel)
        if not matches:
            raise RecoveryError('No matching items in Trash.')
        exact = [match for match in matches if match[2]]
        choices = exact or matches
        if len(choices) != 1:
            return 'Several items match. Ask which one to restore.\n' + '\n'.join(
                f'{path} [Trash ID: {item}]' for item, path, _ in choices[:10])
        item, old_path, _ = choices[0]
        target = self.files.path(str(old_path), resolve_leaf=False)
        if target != old_path:
            raise RecoveryError('The original folder changed. Restore from Files to choose a safe location.')
        with (self.files.directory(self.trash_root / 'files') as origin,
              self.files.directory(self.trash_root / 'info') as info_dir):
            try:
                with self.files.directory(target.parent) as folder:
                    self.files.check_transfer(cancel)
                    self.files.rename_new(origin, item, folder, target.name)
            except FileNotFoundError:
                raise RecoveryError('The trashed item or its original folder is missing.') from None
            try:
                os.unlink(item + '.trashinfo', dir_fd=info_dir)
            except FileNotFoundError:
                pass
            except OSError:
                return f'Restored {target}. A stale Trash entry could not be removed.'
        return f'Restored {target}.'
