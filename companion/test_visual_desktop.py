"""Visual gestures need an authorized picture from the same request in voice or Chat."""
import base64
import json
import tempfile
import unittest
from pathlib import Path

import visual_desktop as visual
from service import LOCAL_TOOL_LABELS, Responses, Service, Store, available_tools, tool_summary


def request(action, **params):
    values = {**dict.fromkeys(visual.FIELDS), 'action':action, **params}
    return visual.arguments({'arguments':json.dumps(values)})


class VisualDesktopTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.events = []
        self.service = Service(Store(Path(temp.name)), self.events.append, environment_key='test')
        self.addCleanup(self.service.close)
        self.service.config.update(enabled=True, desktop_enabled=True, visual_enabled=True)
        self.turns = []
        self.service.request_response = self.turns.append
        self.jpeg = base64.b64encode(bytes.fromhex('ffd8ffe000ffd9')).decode()

    def turn(self, ident, action, **params):
        turn = {'request_id':ident, 'file_items':[], 'file_summary':None}
        self.assertTrue(self.service.begin_local(request(action, **params), 'Use the control', 3, 'text',
                        'example', turn=turn, tool=visual.TOOL['name']))
        pending = self.service.local_pending
        self.service.authorize_local(pending['task'], True)
        return turn, pending

    def picture(self, ticket):
        self.service.command({'type':'visual_result','ticket':ticket,'accepted':True,'image':self.jpeg})

    def test_application_shortcuts_validate_chords_and_keep_older_observations_compatible(self):
        self.assertEqual(request('shortcut',chord='shift+Ctrl+z')['chord'], 'Ctrl+Shift+Z')
        self.assertEqual(request('shortcut',chord='F1')['chord'], 'F1')
        self.assertEqual(request('shortcut',chord='Control+/')['chord'], 'Ctrl+Slash')
        old = dict.fromkeys(visual.FIELDS)
        old.update(action='observe')
        del old['chord']
        self.assertIsNone(visual.arguments({'arguments':json.dumps(old)})['chord'])
        for chord in ('Super+L','Ctrl+Alt+Backspace','Alt+Tab','Alt+F4','Ctrl+Shift+Ctrl+Q',
                      'Ctrl+Power','Shift+S','Ctrl+S,Ctrl+Q'):
            with self.subTest(chord=chord), self.assertRaises(ValueError):
                request('shortcut',chord=chord)
        with self.assertRaises(ValueError):
            request('observe',chord='Ctrl+S')
        with self.assertRaises(ValueError):
            request('shortcut',chord='Ctrl+S',x=500)

    def test_schema_rejects_ungrounded_or_wrong_coordinate_types(self):
        for action, values in [('click', {'x':True,'y':0}), ('observe', {'x':80}), ('drag',{'x':0,'y':1}),
                               ('hover', {'x':0,'y':1001}),('tab',{'x':1}),('click',{'x':2,'y':1,'display':1})]:
            with self.subTest(action=action, values=values), self.assertRaises(ValueError):
                request(action, **values)
        self.assertEqual(request('drag', x=0,y=1000,end_x=30,end_y=200)['end_y'],200)

    def test_observation_is_single_use_request_bound_and_outside_history(self):
        turn, pending = self.turn('one','observe')
        self.picture(pending['visual_ticket'] + 1)
        self.assertFalse(self.turns)
        self.picture(pending['visual_ticket'])
        self.assertEqual(self.turns, [turn])
        self.assertEqual(turn['file_items'][-1],visual.image_item(self.jpeg))
        self.assertNotIn(self.jpeg, str(self.service.store.messages()))
        _, click = self.turn('one','click', x=700,y=650)
        self.assertEqual(self.events[-1]['view'],pending['visual_ticket'])
        self.service.command({'type':'visual_result','ticket':click['visual_ticket'],'accepted':True})
        _, duplicate = self.turn('one','click', x=700,y=650)
        self.assertNotIn('visual_ticket', duplicate)
        _, new = self.turn('one','observe')
        self.picture(new['visual_ticket'])
        _, foreign = self.turn('two','enter')
        self.assertNotIn('visual_ticket', foreign)

    def test_revocation_ignores_late_picture_and_disabled_permission_stops_capture(self):
        turn, pending = self.turn('one','observe')
        self.service.command({'type':'configure','visual_enabled':False})
        self.picture(pending['visual_ticket'])
        self.assertFalse(self.turns)
        self.assertFalse(turn['file_items'])
        _, denied = self.turn('two','observe')
        self.assertNotIn('visual_ticket',denied)
        self.assertNotIn(self.jpeg,str(self.events))

    def test_catalog_is_complete_and_valid_after_result_budget(self):
        class Registered:
            @staticmethod
            def list_projects(): return ['Fixture']
        original = self.service.projects.list_projects
        self.service.projects.list_projects = Registered.list_projects
        self.addCleanup(setattr,self.service.projects,'list_projects',original)
        answer = json.loads(tool_summary(self.service.capabilities()))
        offered = Responses.body('model','',[],desktop=True,projects=True)['tools']
        self.assertEqual(set(answer['capabilities']), {tool['name'] for tool in offered})
        self.assertIn('open_panel',answer['capabilities']['desktop_actions']['operations'])
        self.assertIn('activate', answer['capabilities']['inspect_app']['operations'])
        instructions = self.service.instructions(True, True)
        for tool, _, _ in available_tools(True,True):
            self.assertIn(LOCAL_TOOL_LABELS[tool['name']], instructions)
        self.assertFalse(available_tools(False))
