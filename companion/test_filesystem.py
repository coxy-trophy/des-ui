from datetime import datetime
import errno
import json
import os
from pathlib import Path
import stat
import tempfile
import threading
import time
import unittest
from unittest.mock import patch
import zipfile

from filesystem import FileError, LocalFiles, READ_SIZE, TOOL
from service import Responses, Service, Store


def operation(action, **fields):
    return dict(dict.fromkeys(TOOL['parameters']['required']),
                **{'action': action, **fields})


def tool_response(action, call_id, **fields):
    return Responses.extract({
        'status': 'completed',
        'output': [{'type': 'function_call', 'name': TOOL['name'], 'call_id': call_id,
                    'arguments': json.dumps(operation(action, **fields))}],
    })


class FileTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name)
        self.state = self.home / 'state'
        self.files = LocalFiles(self.home, self.state, self.home / "Trash")
        self.cancel = threading.Event()

    def run_file(self, action, **fields):
        return self.files.dispatch(operation(action, **fields), self.cancel)

    def test_find_list_and_read_outside_a_project(self):
        folder = self.home / 'Documents' / 'Release-Notes'
        folder.mkdir(parents=True)
        path = folder / 'notes.txt'
        path.write_text('Original notes.')
        self.assertIn(f'folder: {folder}', self.run_file('find', query='release notes'))
        self.assertIn(f'file: {path}', self.run_file('list', path=str(folder)))
        self.assertIn('Original notes.', self.run_file('read', path='~/Documents/Release-Notes/notes.txt'))

    def test_find_by_text_type_and_local_modification_date(self):
        path = self.home / 'report.txt'
        path.write_text('Keyword révision')
        previous = self.home / 'old.txt'
        previous.write_text('Keyword révision')
        pdf = self.home / 'report.pdf'
        pdf.write_bytes(b'%PDF-1.7')
        for item, day in ((path, 12), (pdf, 12), (previous, 11)):
            stamp = datetime(2025, 4, day, 12).timestamp()
            os.utime(item, (stamp, stamp))
        result = self.run_file('find', search={'type':'text/*', 'text':'RÉVISION',
                                               'from':'2025-04-12', 'before':'2025-04-13'})
        self.assertIn(str(path), result)
        self.assertNotIn(str(previous), result)
        self.assertNotIn(str(pdf), result)
        self.assertIn('modified 2025-04-12', result)
        self.assertIn(str(pdf), self.run_file('find', search={'type':'pdf'}))

    def test_trash_restore_and_no_overwrite(self):
        path = self.home / 'one draft.txt'
        path.write_text('original')
        self.assertIn('to Trash', self.run_file('trash', path=str(path)))
        self.assertFalse(path.exists())
        self.assertIn('one draft.txt', self.run_file('trash_list', query='draft'))
        entries = list((self.files.trash_root / 'info').iterdir())
        self.assertEqual(len(entries), 1)
        self.assertIn('one%20draft.txt', entries[0].read_text())
        path.write_text('replacement')
        with self.assertRaises(FileExistsError):
            self.run_file('restore', query=path.name)
        self.assertEqual(path.read_text(), 'replacement')
        path.unlink()
        self.assertIn('Restored', self.run_file('restore', query=path.name))
        self.assertEqual(path.read_text(), 'original')
        self.assertEqual(self.run_file('trash_list'), 'No matching items in Trash.')

    def test_group_undo_persists_and_leaves_conflicts_available_for_retry(self):
        folder = self.home / 'Destination'
        folder.mkdir()
        a, b = self.home / 'a.txt', self.home / 'b.txt'
        a.write_text('first')
        b.write_text('second')
        self.run_file('move', sources=[str(a), str(b)], destination=str(folder))
        self.files = LocalFiles(self.home, self.state, self.home / "Trash")
        a.write_text('newer')
        self.assertIn('Undid 1 of 2', self.run_file('undo'))
        self.assertEqual(a.read_text(), 'newer')
        self.assertEqual(b.read_text(), 'second')
        a.unlink()
        self.assertIn('Undid 1 of 1', self.run_file('undo'))
        self.assertEqual(a.read_text(), 'first')
        self.assertIn('no Des moves', self.run_file('undo'))

    def test_undo_declines_to_move_an_item_that_replaced_the_recorded_file(self):
        path, target = self.home / 'before.txt', self.home / 'after.txt'
        path.write_text('original')
        self.run_file('rename', path=str(path), destination=str(target))
        target.unlink()
        target.write_text('replacement')
        self.assertIn('changed since', self.run_file('undo'))
        self.assertFalse(path.exists())
        self.assertEqual(target.read_text(), 'replacement')

    def test_reveal_uses_the_native_shell_and_open_uses_the_document_handler(self):
        path = self.home / 'a report.pdf'
        path.write_bytes(b'%PDF')
        from subprocess import CompletedProcess
        with patch('filesystem.subprocess.run', return_value=CompletedProcess([], 0, b'ok\n', b'')) as launch:
            self.assertIn('Revealed', self.run_file('reveal', path=str(path)))
            self.assertEqual(launch.call_args.args[0], ['des-ui-ctl', 'reveal-file', json.dumps(str(path))])
        with patch('filesystem.subprocess.Popen') as launch:
            launch.return_value.wait.return_value = 0
            self.assertIn('Requested opening', self.run_file('open', path=str(path)))
            self.assertEqual(launch.call_args.args[0], ['xdg-open', str(path)])

    def test_partial_unicode_read_and_exact_edit(self):
        path = self.home / 'long.txt'
        text = 'a' * (READ_SIZE - 1) + 'é' + ' old text, rest of document'
        path.write_text(text)
        path.chmod(0o640)
        self.assertIn(f'offset {READ_SIZE - 1}', self.run_file('read', path=str(path)))
        self.assertIn('é old text', self.run_file('read', path=str(path), offset=READ_SIZE-1))
        self.assertIn('Updated', self.run_file('replace', path=str(path), expected='old text', content='new text'))
        self.assertEqual(path.read_text(), text.replace('old text', 'new text'))
        self.assertEqual(path.stat().st_mode & 0o777, 0o640)
        with self.assertRaisesRegex(FileError, 'exactly once'):
            self.run_file('replace', path=str(path), expected='a', content='several')
        self.assertEqual({p.name for p in self.home.iterdir()}, {'long.txt'})

    def test_create_preserves_existing_files_and_refuses_special_paths(self):
        folder = self.home / 'Notes'
        self.run_file('mkdir', path=str(folder))
        path = folder / 'note.txt'
        self.run_file('create', path=str(path), content='One')
        with self.assertRaises(FileExistsError):
            self.run_file('create', path=str(path), content='Two')
        self.assertEqual(path.read_text(), 'One')
        fifo = folder / 'pipe'
        os.mkfifo(fifo)
        with self.assertRaisesRegex(FileError, 'regular file'):
            self.run_file('read', path=str(fifo))
        secret = folder / '.env'
        secret.write_text('Secret fixture.')
        link = folder / 'shortcut'
        link.symlink_to(secret)
        with self.assertRaisesRegex(FileError, 'protected'):
            self.run_file('read', path=str(link))
        with self.assertRaises(FileError):
            self.run_file('read', path='/proc/self/environ')
        self.cancel.set()
        with self.assertRaisesRegex(FileError, 'cancelled'):
            self.run_file('replace', path=str(path), expected='One', content='Three')
        self.assertEqual(path.read_text(), 'One')

    def test_copy_move_and_rename_binary_files_and_folders(self):
        source = self.home / 'Downloads'
        source.mkdir()
        image = source / 'image.bin'
        image.write_bytes(b'\x00\xfffixture')
        image.chmod(0o640)
        (source / 'shortcut').symlink_to(image.name)
        self.run_file('copy', path='~/Downloads', destination='~/Backup')
        self.assertEqual((self.home / 'Backup/image.bin').read_bytes(), image.read_bytes())
        self.assertEqual((self.home / 'Backup/image.bin').stat().st_mode & 0o777, 0o640)
        self.assertEqual(os.readlink(self.home / 'Backup/shortcut'), image.name)
        self.run_file('move', path='~/Downloads/image.bin', destination='~/Backup/moved.bin')
        self.assertFalse(image.exists())
        self.run_file('rename', path='~/Backup/moved.bin', destination='~/Backup/renamed.bin')
        self.assertTrue((self.home / 'Backup/renamed.bin').is_file())
        with self.assertRaisesRegex(FileError, 'already exists'):
            self.run_file('move', path='~/Backup/image.bin', destination='~/Backup/renamed.bin')
        self.assertTrue((self.home / 'Backup/image.bin').is_file())

    def test_group_move_keeps_conflicts_and_moves_the_other_items(self):
        inbox = self.home / 'Downloads'
        inbox.mkdir()
        reports = self.home / 'Reports'
        reports.mkdir()
        (reports / 'first.pdf').write_bytes(b'old')
        (inbox / 'first.pdf').write_bytes(b'new')
        (inbox / 'second.pdf').write_bytes(b'second')
        result = self.run_file('move', sources=['~/Downloads/first.pdf', '~/Downloads/second.pdf'],
                               destination='~/Reports')
        self.assertIn('Moved 1 of 2', result)
        self.assertIn('already exists', result)
        self.assertTrue((inbox / 'first.pdf').is_file())
        self.assertEqual((reports / 'first.pdf').read_bytes(), b'old')
        self.assertFalse((inbox / 'second.pdf').exists())
        self.assertEqual((reports / 'second.pdf').read_bytes(), b'second')

    def test_copy_into_itself_and_protected_nested_items_leave_no_partial_output(self):
        source = self.home / 'Projects'
        source.mkdir()
        (source / 'safe.txt').write_text('Ordinary file')
        (source / '.env').write_text('Secret fixture')
        with self.assertRaisesRegex(FileError, 'outside the source'):
            self.run_file('copy', path='~/Projects', destination='~/Projects/duplicate')
        for action in ('copy', 'move'):
            with self.assertRaisesRegex(FileError, 'protected items'):
                self.run_file(action, path='~/Projects', destination='~/duplicate')
            self.assertFalse((self.home / 'duplicate').exists())
            self.assertTrue((source / '.env').is_file())
            self.assertEqual(list(self.home.iterdir()), [source])

    def test_cross_filesystem_file_move_only_unlinks_after_the_copy_commits(self):
        original = self.home / 'audio.bin'
        destination = self.home / 'copied.bin'
        original.write_bytes(b'\x00fixture')
        rename_new = self.files.rename_new

        def rename(source_dir, source, target_dir, target):
            if source == original.name:
                raise OSError(errno.EXDEV, 'cross-device test')
            return rename_new(source_dir, source, target_dir, target)

        with patch.object(self.files, 'rename_new', side_effect=rename):
            self.assertIn('Moved', self.run_file('move', path='~/audio.bin', destination='~/copied.bin'))
        self.assertFalse(original.exists())
        self.assertEqual(destination.read_bytes(), b'\x00fixture')

    def test_cross_filesystem_move_keeps_source_if_destination_cannot_sync(self):
        original = self.home / 'original.bin'
        original.write_bytes(b'fixture')
        rename_new = self.files.rename_new
        fsync = os.fsync

        def rename(source_dir, source, target_dir, target):
            if source == original.name:
                raise OSError(errno.EXDEV, 'cross-device test')
            return rename_new(source_dir, source, target_dir, target)

        def sync(descriptor):
            if stat.S_ISDIR(os.fstat(descriptor).st_mode):
                raise OSError(errno.EIO, 'directory sync test')
            return fsync(descriptor)

        with (patch.object(self.files, 'rename_new', side_effect=rename),
              patch('filesystem.os.fsync', side_effect=sync)):
            result = self.run_file('move', path='~/original.bin', destination='~/copy.bin')
        self.assertIn('source was kept', result)
        self.assertEqual(original.read_bytes(), (self.home / 'copy.bin').read_bytes())

    def test_office_edits_replace_text_across_runs_and_keep_other_parts(self):
        word = 'http://schemas.openxmlformats.org/wordprocessingml/2006/main'
        odf_text = 'urn:oasis:names:tc:opendocument:xmlns:text:1.0'
        odf_office = 'urn:oasis:names:tc:opendocument:xmlns:office:1.0'
        documents = [
            ('draft.docx', 'word/document.xml',
             f'<w:document xmlns:w="{word}"><w:body><w:p>'
             '<w:r><w:rPr><w:b/></w:rPr><w:t>Start old </w:t></w:r>'
             '<w:r><w:t>title end.</w:t></w:r></w:p></w:body></w:document>',
             '<w:b/>', 'Start new title'),
            ('draft.odt', 'content.xml',
             f'<office:document-content xmlns:office="{odf_office}" xmlns:text="{odf_text}">'
             '<office:body><office:text><text:h><text:span text:style-name="Bold">Start old </text:span>'
             'title end.</text:h></office:text></office:body></office:document-content>',
             'text:style-name="Bold"', 'Start new title'),
        ]
        for name, member, xml, formatting, changed in documents:
            with self.subTest(name=name):
                path = self.home / name
                with zipfile.ZipFile(path, 'w') as archive:
                    archive.writestr(member, xml)
                    archive.writestr('extra.bin', b'\x00\xfffixture')
                self.assertIn('Start old title end.', self.run_file('read', path=str(path)))
                self.run_file('replace', path=str(path), expected='old title', content='new title')
                self.assertIn('Start new title end.', self.run_file('read', path=str(path)))
                with zipfile.ZipFile(path) as archive:
                    after = archive.read(member).decode()
                    self.assertIn(formatting, after)
                    self.assertIn(changed, after)
                    self.assertEqual(archive.read('extra.bin'), b'\x00\xfffixture')
                before = path.read_bytes()
                with self.assertRaisesRegex(FileError, 'not found'):
                    self.run_file('replace', path=str(path), expected='missing', content='Foo')
                self.assertEqual(path.read_bytes(), before)

    def test_voice_can_request_a_move_with_no_registered_projects(self):
        source = self.home / 'sample.pdf'
        source.write_bytes(b'%PDF-1.7')
        (self.home / 'Documents').mkdir()

        class Voice:
            def __init__(self, emit, transcript):
                self.transcript = transcript
                self.outputs = []

            def start(self, *args, **options):
                self.options = options

            def stop(self, reason):
                pass

            def desktop_result(self, call_id, summary, *, followup=False):
                self.outputs.append((call_id, summary, followup))

        events = []
        service = Service(Store(self.state), events.append, environment_key='fixture', voice_factory=Voice)
        self.addCleanup(service.close)
        service.files = self.files
        service.command({'type': 'configure', 'enabled': True, 'desktop_enabled': True})
        service.command({'type': 'voice_start', 'id': 12})
        draft = self.home / 'Documents' / source.name
        service.voice.transcript('user', 'Move my sample PDF into Documents.')
        service.voice.options['desktop']({
            'name': TOOL['name'], 'call_id': 'move',
            'arguments': json.dumps(operation('move', path=str(source), destination=str(draft.parent))),
        })
        service.pump()
        event = next(e for e in events if e['type'] == 'project_request')
        self.assertEqual(event['client_id'], 12)
        self.assertTrue(source.is_file())
        service.command({'type': 'project_authorized', 'task': event['task'], 'allowed': True})
        deadline = time.monotonic() + 3
        while not service.voice.outputs:
            self.assertLess(time.monotonic(), deadline)
            service.pump()
            time.sleep(.005)
        self.assertIn('Moved', service.voice.outputs[0][1])
        self.assertFalse(source.exists())
        self.assertEqual(draft.read_bytes(), b'%PDF-1.7')

    def test_chat_can_discover_and_edit_without_registration(self):
        path = self.home / 'draft.txt'
        path.write_text('old headline')
        calls = []

        class Provider:
            def request(_, key, model, instructions, context, **options):
                calls.append(options)
                if len(calls) == 1:
                    return tool_response('find', 'find', query='draft')
                items = Responses.body(model, instructions, context, **options)['input']
                if len(calls) == 2:
                    assert 'file: ' + str(path) in items[-1]['output']
                    return tool_response('read', 'read', path=str(path))
                if len(calls) == 3:
                    assert 'old headline' in items[-1]['output']
                    return tool_response('replace', 'edit', path=str(path),
                                         expected='old headline', content='new headline')
                assert 'Updated' in items[-1]['output']
                return {'reply': 'Updated the draft.', 'identity': ''}

        events = []
        service = Service(Store(self.state), events.append, provider=Provider(), environment_key='fixture')
        self.addCleanup(service.close)
        service.files = self.files
        service.command({'type': 'configure', 'enabled':True, 'desktop_enabled':True})
        service.command({'type': 'send', 'text': 'Find my draft and update the headline', 'id':7})
        authorized = set()
        deadline = time.monotonic() + 4
        while not any(e.get('text') == 'Updated the draft.' for e in events):
            self.assertLess(time.monotonic(), deadline, str(events[-1]))
            service.pump()
            for event in events.copy():
                if event['type'] == 'project_request' and event['task'] not in authorized:
                    self.assertEqual(event['client_id'], 7)
                    self.assertTrue(event['followup'])
                    self.assertEqual(path.read_text(), 'old headline')
                    authorized.add(event['task'])
                    service.command({'type': 'project_authorized', 'task':event['task'], 'allowed':True})
            time.sleep(.005)
        self.assertEqual(len(authorized), 3)
        self.assertEqual(path.read_text(), 'new headline')
        self.assertEqual(service.store.request_count(), 1)
        self.assertEqual(service.projects.list_projects(), [])

    def test_denied_chat_file_call_never_mutates_the_target(self):
        path = self.home / 'denied.txt'

        class Provider:
            def request(self, *args, **kwargs):
                return tool_response('create', 'blocked', path=str(path), content='No.')

        events = []
        service = Service(Store(self.state), events.append, provider=Provider(), environment_key='fixture')
        self.addCleanup(service.close)
        service.command({'type': 'configure', 'enabled':True, 'desktop_enabled':True})
        service.command({'type': 'send', 'text': 'Create a draft', 'id':7})
        deadline = time.monotonic() + 3
        while not any(e['type'] == 'project_request' for e in events):
            self.assertLess(time.monotonic(), deadline)
            service.pump()
            time.sleep(.005)
        event = next(e for e in events if e['type'] == 'project_request')
        service.command({'type': 'project_authorized', 'task':event['task'], 'allowed':False})
        self.assertFalse(path.exists())
        self.assertIn('File access is unavailable', service.store.messages()[-1]['text'])

    def test_desktop_tools_include_files_without_a_project(self):
        self.assertNotIn('tools', Responses.body('model', 'prompt', []))
        self.assertIn(TOOL, Responses.body('model', 'prompt', [], desktop=True)['tools'])
