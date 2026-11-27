import json
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from app_view import AppView, AppViewError, Focus, call_arguments, desktop_focus


class Node:
    sequence = 0

    def __init__(self, role, label='', children=(), states=('showing', 'visible', 'enabled')):
        Node.sequence += 1
        self.path = '/node/' + str(Node.sequence)
        self.role, self.label, self.children, self.states = role, label, list(children), states
        self.reads = 0

    def get_name(self):
        self.reads += 1
        return self.label

    def get_role(self):
        return SimpleNamespace(value_nick=self.role)

    def get_child_count(self):
        return len(self.children)

    def get_text_iface(self):
        return None

    def clear_cache(self):
        pass

    def get_process_id(self):
        return 42


class Backend:
    class error(Exception):
        pass

    def __init__(self, apps):
        self.api = SimpleNamespace(get_desktop=lambda index: Node('desktop', children=apps))
        self.states = SimpleNamespace(**{s.upper():s for s in ('active','visible','showing','defunct','editable','enabled')})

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
