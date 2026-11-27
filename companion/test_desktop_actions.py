import json
import unittest

from companion import desktop


class DesktopActionsTests(unittest.TestCase):
    def decode(self, kind, app=None, value=None):
        action = {'action': kind, 'app': app, 'value': value}
        item = {'name': desktop.TOOL['name'], 'arguments': json.dumps({'actions': [action]})}
        return desktop.actions_from(item)

    def test_only_named_panels_take_explicit_states(self):
        for kind in ('open_panel', 'collapse_panel'):
            for panel in ('left', 'right', 'bottom'):
                self.assertEqual(self.decode(kind, panel)[0]['app'], panel)
            with self.assertRaises(ValueError):
                self.decode(kind, 'all')
            with self.assertRaises(ValueError):
                self.decode(kind, 'left', 1)

    def test_shortcut_discovery_and_ids_have_distinct_arguments(self):
        self.assertEqual(self.decode('list_shortcuts', 'Windows', 12)[0]['value'], 12)
        self.assertEqual(self.decode('list_shortcuts')[0]['value'], None)
        self.assertTrue(self.decode('invoke_shortcut', 'desktop.workspace_3'))
        for name, app, value in [('invoke_shortcut', 'Super+3', None),
                                 ('invoke_shortcut', 'shell.quit', None),
                                 ('invoke_shortcut', 'desktop.workspace_3', 1),
                                 ('list_shortcuts', 'workspaces', True),
                                 ('list_shortcuts', 'workspace\n3', None),
                                 ('list_shortcuts', None, 256)]:
            with self.subTest(kind=name, app=app, value=value), self.assertRaises(ValueError):
                self.decode(name, app, value)
