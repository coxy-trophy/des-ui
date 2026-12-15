import json
import socket
from pathlib import Path
from tempfile import TemporaryDirectory
import threading
import time
import unittest
from unittest.mock import patch

from browser_actions import BrowserActions, BrowserError, BrowserTab, Control, Page, TOOL, call_arguments
from filesystem import FileError, LocalFiles, TOOL as FILE_TOOL
from service import Responses, Service, Store


INSPECT = {'action':'inspect', 'control':None, 'path':None, 'value':None}


class PickerPathTests(unittest.TestCase):
    def test_long_runtime_path_has_actionable_error(self):
        from browser_actions import picker_socket
        with TemporaryDirectory() as base:
            long_dir = Path(base) / ('x' * 112)
            long_dir.mkdir(mode=0o700)
            with self.assertRaisesRegex(BrowserError, 'XDG_RUNTIME_DIR'):
                with picker_socket(long_dir):
                    self.fail('long socket path accepted')


class BrowserFixture:
    class error(Exception):
        pass

    def __init__(self, runtime):
        self.socket = runtime / 'des-ui-companion/browser-picker.sock'
        self.uri = 'https://mail.example.invalid/drafts/1?session=private'
        self.pid = 150
        self.presses = 0
        self.result = None
        self.other_client_received = None
        self.items = [Control('/attachment', 'Attach files', 'New draft', None, 0)]
        self.field = 'old text'
        self.tab_names = {'/one': 'Invoice', '/two': 'Build logs', '/three': 'Release notes'}
        self.selected_tab = '/one'

    def tabs(self, cancel, deadline):
        return (self.pid, '/window'), [
            BrowserTab(path, name, path == self.selected_tab, None, 0) for path, name in self.tab_names.items()]

    def page(self, cancel, deadline):
        return Page(self.pid, '/window', '/document', self.uri, 'New draft', None, 'New draft - Brave')

    def controls(self, page, cancel, deadline):
        return self.items

    def attachment_count(self, page, cancel, deadline, filename):
        return int(self.result is not None and filename in self.result)

    def read(self, page, cancel, deadline, query):
        return ['Office hours are 9 to 5.'] if query in 'office hours are 9 to 5.' else []

    def field_text(self, control):
        return self.field

    def focus_field(self, control):
        return True

    def field_has_focus(self, control):
        return True

    def select_text(self, control):
        return True

    def selected_text(self, control):
        return True

    def press(self, control):
        self.presses += 1
        if isinstance(control, BrowserTab):
            self.selected_tab = control.path
            return True
        if control.operation != 'attach_file':
            return True

        def choose():
            for pid in (self.pid + 1, self.pid):
                with socket.socket(socket.AF_UNIX) as client:
                    client.settimeout(2)
                    client.connect(str(self.socket))
                    client.sendall(f'{pid}\n'.encode())
                    got = client.recv(4096).decode().strip()
                if pid == self.pid:
                    self.result = got
                else:
                    self.other_client_received = got

        threading.Thread(target=choose, daemon=True).start()
        return True


class BrowserTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory(prefix='des-browser-')
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.file = self.root / 'invoice.pdf'
        self.file.write_bytes(b'%PDF-fixture')
        self.backend = BrowserFixture(self.root)
        self.cancel = threading.Event()
        self.browser = BrowserActions(LocalFiles(home=self.root), backend_factory=lambda: self.backend,
                                      runtime=self.root)

    def inspect(self):
        result = self.browser.dispatch(INSPECT, 'request', self.cancel)
        self.assertNotIn('session=private', result)
        return {'action':'attach_file', 'path':str(self.file),
                'control':json.loads(result)['controls'][0]['control'], 'value':None}

    def test_attachment_checks_the_portal_client_and_confirms_the_filename(self):
        args = self.inspect()
        summary = self.browser.dispatch(args, 'request', self.cancel)
        self.assertIn('Attached invoice.pdf', summary)
        self.assertEqual(self.backend.result, self.file.as_uri())
        self.assertEqual(self.backend.other_client_received, '')
        self.assertIn('already attempted', self.browser.dispatch(args, 'request', self.cancel))
        self.assertEqual(self.backend.presses, 1)

    def test_changed_draft_protected_file_and_stale_request_do_not_open_the_picker(self):
        args = self.inspect()
        with self.assertRaisesRegex(BrowserError, 'Inspect the page'):
            self.browser.dispatch(args, 'different-request', self.cancel)
        secret = self.root / '.env'
        secret.write_text('fixture')
        with self.assertRaises(FileError):
            self.browser.dispatch({**args, 'path':str(secret)}, 'request', self.cancel)
        self.backend.uri = 'https://mail.example.invalid/drafts/2'
        with self.assertRaisesRegex(BrowserError, 'page changed'):
            self.browser.dispatch(args, 'request', self.cancel)
        self.assertEqual(self.backend.presses, 0)

    def test_indistinguishable_controls_are_withheld_and_invalidated(self):
        args = self.inspect()
        self.backend.items.append(Control('/different', 'Attach files', 'New draft', None, 0))
        with self.assertRaisesRegex(BrowserError, 'control changed'):
            self.browser.dispatch(args, 'request', self.cancel)
        snapshot = json.loads(self.browser.dispatch(INSPECT, 'request', self.cancel))
        self.assertEqual(snapshot['controls'], [])
        self.assertEqual(snapshot['ambiguous_controls'], 2)
        self.assertEqual(self.backend.presses, 0)

    def test_browser_read_navigation_and_text_use_the_observed_controls(self):
        self.backend.items += [
            Control('/link', 'Travel policy', '', None, 0, 'activate', 'link'),
            Control('/field', 'Subject', '', None, None, 'fill', 'field'),
        ]
        result = self.browser.dispatch({**INSPECT, 'action':'read', 'value':'office'}, 'request', self.cancel)
        self.assertEqual(json.loads(result)['visible_text'], ['Office hours are 9 to 5.'])
        snapshot = json.loads(self.browser.dispatch(INSPECT, 'request', self.cancel))
        refs = {item['action']:item['control'] for item in snapshot['controls']}
        link = {**INSPECT, 'action':'activate', 'control':refs['activate']}
        self.assertIn('Activated Travel policy', self.browser.dispatch(link, 'request', self.cancel))
        with self.assertRaisesRegex(BrowserError, 'already received'):
            self.browser.dispatch(link, 'request', self.cancel)

        native_operations = []
        def native(phase, page, text):
            native_operations.append((phase, page.pid, page.window_title))
            if phase == 'text':
                self.backend.field = text
            return True

        field = {**INSPECT, 'action':'fill', 'control':refs['fill'], 'value':'Trip dates'}
        self.assertIn('verified', self.browser.dispatch(field, 'request', self.cancel, native))
        self.assertEqual(native_operations, [('focus',150,'New draft - Brave'), ('text',150,'New draft - Brave')])
        with self.assertRaisesRegex(BrowserError, 'Choose a control for this action'):
            self.browser.dispatch({**field, 'control':refs['activate']}, 'request', self.cancel, native)

    def test_tabs_require_a_fresh_unique_target_and_verify_the_selected_tab(self):
        listing = {**INSPECT, 'action': 'list_tabs', 'value': 'build'}
        tabs = json.loads(self.browser.dispatch(listing, 'request', self.cancel))['tabs']
        self.assertEqual([item['title'] for item in tabs], ['Build logs'])
        switch = {**INSPECT, 'action': 'switch_tab', 'control': tabs[0]['control']}
        with self.assertRaisesRegex(BrowserError, 'List the tabs again'):
            self.browser.dispatch(switch, 'next request', self.cancel)
        self.backend.tab_names['/new'] = 'Build logs'
        with self.assertRaisesRegex(BrowserError, 'tab or browser window changed'):
            self.browser.dispatch(switch, 'request', self.cancel)
        duplicates = json.loads(self.browser.dispatch(listing, 'request', self.cancel))['tabs']
        self.assertTrue(all(item.get('ambiguous') and 'control' not in item for item in duplicates))
        del self.backend.tab_names['/new']
        switch['control'] = json.loads(self.browser.dispatch(listing, 'request', self.cancel))['tabs'][0]['control']
        self.backend.selected_tab = '/three'
        with self.assertRaisesRegex(BrowserError, 'selected browser tab changed'):
            self.browser.dispatch(switch, 'request', self.cancel)
        self.assertEqual(self.backend.presses, 0)
        switch['control'] = json.loads(self.browser.dispatch(listing, 'request', self.cancel))['tabs'][0]['control']
        self.assertIn('verified', self.browser.dispatch(switch, 'request', self.cancel))
        self.assertEqual(self.backend.selected_tab, '/two')

    def test_open_url_uses_the_default_handler_without_accessibility_or_duplicate_launches(self):
        address = 'https://example.org/docs?q=one%20two'
        args = call_arguments({'arguments': json.dumps({**INSPECT, 'action': 'open_url', 'value': address})})
        with patch('browser_actions.open_desktop_handler', return_value='accepted') as handler:
            self.assertEqual(self.browser.dispatch(args, 'request', self.cancel), 'accepted')
            self.assertIn('already received', self.browser.dispatch(args, 'request', self.cancel))
            self.assertIsNone(self.browser.backend)
            handler.assert_called_once_with(['xdg-open', address], 'the browser address on example.org')
        for value in ('http://localhost:3000/', 'http://127.0.0.1:8080', 'http://[::1]:8000',
                      'https://printer.local/status'):
            self.assertEqual(call_arguments({'arguments': json.dumps({**args, 'value': value})})['value'], value)
        for value in ('file:///tmp/x', 'https://example.org\\@elsewhere.org', 'https://a@b.example.org',
                      'http://example.org:65536', 'https://-bad.example', 'https://example.org/\nx'):
            with self.subTest(value=value), self.assertRaises(BrowserError):
                call_arguments({'arguments': json.dumps({**args, 'value': value})})

    def test_voice_can_find_a_file_and_attach_it_in_one_authorized_request(self):
        class Voice:
            def __init__(self, emit, transcript):
                self.transcript = transcript
                self.results = []

            def start(self, *args, **options):
                self.options = options

            def desktop_result(self, call, summary, *, followup=False):
                self.results.append((call, summary, followup))

            def stop(self, reason):
                pass

        events = []
        service = Service(Store(self.root / 'state'), events.append, environment_key='fixture', voice_factory=Voice)
        self.addCleanup(service.close)
        service.browser = self.browser
        service.files = self.browser.files
        service.command({'type':'configure', 'enabled':True, 'desktop_enabled':True})
        service.command({'type':'voice_start', 'id':12})
        self.assertEqual(service.voice.options['tools'],
                         Responses.body('model', 'instructions', [], desktop=True)['tools'])
        self.assertIn(TOOL, service.voice.options['tools'])
        service.voice.transcript('user', 'Put the invoice I just downloaded into this draft.')

        def run(tool, args, call_id):
            service.voice.options['desktop']({'name':tool['name'], 'call_id':call_id, 'arguments':json.dumps(args)})
            service.pump()
            request = [e for e in events if e['type'] == 'project_request'][-1]
            self.assertFalse(any(call_id == result[0] for result in service.voice.results))
            service.command({'type':'project_authorized', 'task':request['task'], 'allowed':True})
            end = time.monotonic() + 3
            while time.monotonic() < end:
                service.pump()
                for identifier, summary, followup in service.voice.results:
                    if identifier == call_id:
                        self.assertTrue(followup, summary)
                        return summary
                time.sleep(.005)
            self.fail(f'No result for {call_id}')

        inspection = json.loads(run(TOOL, INSPECT, 'page'))
        fields = dict.fromkeys(FILE_TOOL['parameters']['required'])
        fields.update(action='find', path=str(self.root), query='invoice')
        found = run(FILE_TOOL, fields, 'find')
        self.assertIn(str(self.file), found)
        result = run(TOOL, {'action':'attach_file', 'path':str(self.file),
                            'control':inspection['controls'][0]['control'], 'value':None}, 'attach')
        self.assertIn('Attached invoice.pdf', result)
