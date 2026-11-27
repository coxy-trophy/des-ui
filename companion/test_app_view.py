import json
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from app_view import AppView, AppViewError, Focus, call_arguments, desktop_focus, field_text


class Node:
    sequence = 0

    def __init__(self, role, label='', children=(), states=('showing', 'visible', 'enabled')):
        Node.sequence += 1
        self.path = '/node/' + str(Node.sequence)
        self.role, self.label, self.children, self.states = role, label, list(children), set(states)
        self.reads = 0
        self.text = ''
        self.attrs = {}
        self.applied = 0

    def get_name(self):
        self.reads += 1
        return self.label

    def get_role(self):
        return SimpleNamespace(value_nick=self.role)

    def get_child_count(self):
        return len(self.children)

    def get_text_iface(self):
        return self if 'editable' in self.states else None

    def get_editable_text_iface(self):
        return self.get_text_iface()

    def get_character_count(self):
        return len(self.text)

    def set_text_contents(self, text):
        self.applied += 1
        self.text = text
        return True

    def get_attributes(self):
        return self.attrs

    def get_document_attributes(self):
        return self.attrs

    def get_action_iface(self):
        return self if self.role not in ('frame', 'entry', 'text') else None

    @staticmethod
    def get_n_actions():
        return 1

    @staticmethod
    def get_action_name(index):
        return 'click'

    def do_action(self, index):
        self.applied += 1
        if self.role == 'check-box':
            self.states.symmetric_difference_update({'checked'})
        if self.role == 'page-tab':
            self.states.add('selected')
        return True

    def get_value_iface(self):
        return self if self.role == 'scroll-bar' else None

    def get_minimum_value(self): return 0.0
    def get_maximum_value(self): return 200.0
    def get_minimum_increment(self): return 1.0
    def get_current_value(self): return self.position
    def set_current_value(self, value):
        self.position = value
        return True

    def get_component_iface(self):
        return self

    def grab_focus(self):
        self.states.add('focused')
        return True

    def clear_cache(self):
        pass

    def get_process_id(self):
        return 42


class Backend:
    class error(Exception):
        pass

    def __init__(self, apps):
        self.api = SimpleNamespace(get_desktop=lambda index: Node('desktop', children=apps),
                                   Text=SimpleNamespace(get_text=lambda node, start, end: node.text))
        self.states = SimpleNamespace(**{s.upper():s for s in (
            'active','visible','showing','defunct','editable','enabled','checked','pressed','indeterminate','selected','selectable','focused','multi_line','vertical','horizontal')})

    @staticmethod
    def children(node):
        return iter(node.children)

    @staticmethod
    def has_states(node, *states):
        return all(s in node.states for s in states)


class NativeInspectionTests(unittest.TestCase):
    def setUp(self):
        self.cancel = threading.Event()
        self.focus = Focus('org.example.Atlas', 'Atlas Notes', 1)
        self.window = Node('frame', self.focus.title, states=('showing', 'visible', 'active'))
        self.app = Node('application', 'Atlas', [self.window])
        self.backend = Backend([self.app])
        self.tool = AppView(backend_factory=lambda:self.backend, focus=lambda:self.focus)

    def ask(self, query=None):
        request = call_arguments({'arguments': json.dumps({'query': query})})
        return json.loads(self.tool.dispatch(request, self.cancel))

    def test_only_visible_named_controls_and_read_only_labels_and_query(self):
        hidden = Node('label', 'hidden user data', states=())
        field = Node('entry', 'unsent draft', children=[Node('label', 'nested text')])
        self.window.children.extend([Node('label','Render complete'), Node('button','Open render'), hidden,
                                     field, Node('push-button','Disabled action', states=('visible','showing'))])
        self.assertEqual(self.ask()['items'], [{'role':'label','label':'Render complete'},
                                                {'role':'button','label':'Open render'}])
        self.assertEqual(len(self.ask('COMPLETE')['items']),1)
        self.assertEqual((hidden.reads, field.reads, field.children[0].reads), (0, 0, 0))

    def test_only_unique_active_window_and_native_identity(self):
        self.window.states = ('showing', 'visible')
        with self.assertRaisesRegex(AppViewError, 'active'):
            self.ask()
        self.window.states = ('showing', 'visible', 'active')
        other = Node('frame', 'Another window', states=self.window.states)
        self.app.children.append(other)
        with self.assertRaisesRegex(AppViewError, 'More than one'):
            self.ask()
        self.app.children.remove(other)
        self.app.label = 'Another app'
        with self.assertRaisesRegex(AppViewError, 'does not match'):
            self.ask()
        self.app.label = 'Atlas'
        self.window.label = 'Different document'
        with self.assertRaisesRegex(AppViewError, 'does not match'):
            self.ask()

    def test_private_nodes_windows_and_focus_change_withhold_all_results(self):
        self.window.children.append(Node('label', 'Public heading'))
        for role, label in [('password-text',''), ('terminal',''), ('document-web',''), ('label','API key')]:
            self.window.children.append(Node(role, label))
            with self.subTest(role=role), self.assertRaisesRegex(AppViewError, 'private'):
                self.ask()
            self.window.children.pop()
        for title in ['Sign in to continue', 'Payment', 'KeePassXC', 'Alacritty', 'Firefox']:
            self.focus = Focus('org.example.Atlas', title, 1)
            with self.assertRaisesRegex(AppViewError, 'outside'):
                self.ask()
        self.focus = Focus('org.example.Atlas', 'Atlas Notes', 1)
        focus = iter([self.focus, Focus('other', 'elsewhere', 1)])
        self.tool.focus = lambda:next(focus)
        with self.assertRaisesRegex(AppViewError, 'Focus changed'):
            self.ask()

    def test_compositor_requires_connected_unlocked_foreground_and_reports_no_other_app(self):
        app = {'place':'main','index':0,'app_id':'org.example.Atlas','title':'Atlas'}
        state = {'connected':True, 'locked':False, 'focus':0, 'apps':[app]}
        def read_snapshot(value):
            proc = SimpleNamespace(stdout=b'ok ' + json.dumps(value).encode())
            with patch('app_view.subprocess.run', return_value=proc):
                return desktop_focus()
        self.assertEqual(read_snapshot(state), Focus('org.example.Atlas', 'Atlas', 0))
        for change in [{'locked':True}, {'focus':None}, {'connected':False}, {'focus':-1},
                       {'apps':[{**app, 'place':'hidden'}]}]:
            with self.subTest(change=change), self.assertRaises(AppViewError):
                read_snapshot({**state, **change})

    def op(self, action, *, request='spoken-turn', value=None, control=None, query=None, native=None):
        args = call_arguments({'arguments': json.dumps(dict(action=action, query=query, control=control, value=value))})
        return self.tool.dispatch(args, self.cancel, request_id=request, native_input=native)

    def test_draft_and_append_use_current_field_without_disclosing_the_existing_value(self):
        field = Node('text', 'Compose', states=('showing','visible','enabled','editable','multi_line'))
        self.window.children = [field]
        ref = json.loads(self.op('controls'))['controls'][0]['control']
        with self.assertRaisesRegex(AppViewError, 'again'):
            self.op('draft', request='other-turn', control=ref, value='Hello')
        ref = json.loads(self.op('controls'))['controls'][0]['control']
        self.assertIn('Verified', self.op('draft', control=ref, value='Hello\nthere'))
        self.assertEqual(field.text, 'Hello\nthere')
        listing = self.op('controls')
        self.assertNotIn('Hello', listing)
        ref = json.loads(listing)['controls'][0]['control']
        with self.assertRaisesRegex(AppViewError, 'already has a draft'):
            self.op('draft', control=ref, value='Replacement')
        self.assertIn('Verified', self.op('append', control=ref, value='!'))
        self.assertEqual(field.text, 'Hello\nthere!')
        with self.assertRaisesRegex(AppViewError, 'changed'):
            self.op('append', control=ref, value='!')

    def test_ordinary_controls_revalidate_and_private_or_ambiguous_fields_are_withheld(self):
        secret = Node('entry', 'Account', states=('showing','visible','enabled','editable'))
        secret.attrs = {'autocomplete': 'current-password'}
        toggle, tab, button = Node('check-box','Show grid'), Node('page-tab','History'), Node('button','Details')
        self.window.children = [toggle, tab, button, secret, Node('button','Open'), Node('button','Open')]
        snapshot = json.loads(self.op('controls'))
        self.assertEqual(snapshot['ambiguous_controls'], 2)
        controls = {item['label']:item['control'] for item in snapshot['controls']}
        self.assertEqual(set(controls), {'Show grid', 'History', 'Details'})
        self.assertIn('Verified', self.op('set_checked', control=controls['Show grid'], value='on'))
        self.assertIn('already', self.op('set_checked', control=controls['Show grid'], value='on'))
        self.assertIn('Verified', self.op('select', control=controls['History']))
        self.assertIn('accepted activation', self.op('activate', control=controls['Details']))
        with self.assertRaisesRegex(AppViewError, 'already attempted'):
            self.op('activate', control=controls['Details'])
        self.window.children[0] = Node('check-box','Show grid')
        with self.assertRaisesRegex(AppViewError, 'changed'):
            self.op('set_checked', control=controls['Show grid'], value='off')
        self.assertEqual(secret.reads, 0)

    def test_chatgpt_app_document_drafts_into_verified_composer_without_an_enter_event(self):
        self.focus = Focus('chatgpt', 'ChatGPT', 1)
        self.app.label, self.window.label = 'Codex', 'ChatGPT'
        doc = Node('document-web')
        doc.attrs['URI'] = 'app://-/index.html'
        editor = Node('entry', 'Message', states=('showing','visible','enabled','editable'))
        nested = Node('document-web', children=[Node('button', 'Hidden frame control')])
        nested.attrs['URI'] = 'https://example.org/'
        first_party = Node('document-web')
        first_party.attrs['URI'] = 'https://chatgpt.com/'
        first_party.children = [editor]
        doc.children = [first_party, nested]
        self.window.children = [doc]
        controls = json.loads(self.op('controls'))['controls']
        self.assertEqual([row['label'] for row in controls], ['Message'])
        calls = []
        def send(phase, window, text):
            calls.append((phase, window.pid, window.window_title, text))
            editor.text = text
            return True
        self.assertIn('Verified', self.op('draft', control=controls[0]['control'], value='A draft.', native=send))
        self.assertEqual(calls, [('text', 42, 'ChatGPT', 'A draft.')])
        self.assertEqual(editor.applied, 0)

    def test_scrollbar_uses_observed_axis_and_verifies_movement(self):
        bar = Node('scroll-bar',states=('showing','visible','enabled','vertical'))
        bar.position = 40
        self.window.children = [bar]
        ref = json.loads(self.op('controls'))['controls'][0]['control']
        with self.assertRaisesRegex(AppViewError,'axis'):
            self.op('scroll',control=ref,value='left')
        self.assertIn('scrolled down',self.op('scroll',control=ref,value='down'))
        self.assertGreater(bar.position,40)
        with self.assertRaisesRegex(AppViewError, 'already attempted'):
            self.op('scroll',control=ref,value='down')
        bar.position = 0
        self.assertIn('already',self.op('scroll',control=ref,value='up'))

    def test_chromium_plain_paragraphs_are_read_back_exactly_and_attachments_are_preserved(self):
        paragraph = Node('paragraph', states=('showing','visible','enabled','editable'))
        composer = Node('section', 'Message', [paragraph], states=('showing','visible','enabled','editable'))
        paragraph.text, composer.text = '\n', '\ufffc'
        self.window.children = [composer]
        self.assertEqual(field_text(self.backend, composer), '')
        self.assertEqual(json.loads(self.op('controls'))['controls'][0]['label'], 'Message')
        paragraph.text = 'Old message'
        self.assertEqual(field_text(self.backend, composer), 'Old message')
        image = Node('image')
        composer.children.append(image)
        composer.text += '\ufffc'
        self.assertEqual(json.loads(self.op('controls'))['controls'], [])
        self.assertEqual(image.reads, 0)

    def test_newlines_in_single_line_fields_are_rejected_before_editing(self):
        field = Node('entry', 'Title', states=('showing','visible','enabled','editable'))
        self.window.children = [field]
        ref = json.loads(self.op('controls'))['controls'][0]['control']
        with self.assertRaisesRegex(AppViewError, 'single line'):
            self.op('draft', control=ref, value='a\nb')
        self.assertEqual(field.applied, 0)

    def test_malformed_accessibility_text_does_not_leave_edits_pending(self):
        field = Node('entry', 'Title', states=('showing','visible','enabled','editable'))
        self.window.children = [field]
        for bad in (None, b'unexpected', '\ud800'):
            with self.subTest(value=repr(bad)):
                self.backend.api.Text.get_text = lambda *_, result=bad: result
                self.assertEqual(json.loads(self.op('controls'))['controls'], [])
                self.assertEqual(field.applied, 0)
