import json
import os
from pathlib import Path
import tempfile
import threading
import time
import unittest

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
        self.files = LocalFiles(self.home, self.state)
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
