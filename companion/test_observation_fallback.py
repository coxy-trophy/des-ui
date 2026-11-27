"""Only an unavailable read-only observation can carry the original turn to another tool."""
import json
from pathlib import Path
import tempfile
import time
from types import SimpleNamespace
import unittest
from unittest.mock import Mock

from app_view import AppView, Focus
from browser_actions import AccessibilityUnavailable, AtspiBrowser, BrowserActions, BrowserError
from service import Responses, Service, Store
from test_voice import Audio, Socket
from voice import LiveVoice


def call(name, action, identifier, **values):
    return {'type':'function_call', 'name':name, 'call_id':identifier,
            'arguments':json.dumps(dict(action=action, **values))}


APP = call('inspect_app','controls','inspect',query=None,control=None,value=None)
PAGE = call('browser_page','inspect','inspect',control=None,path=None,value=None)
SHORTCUT = {'type':'function_call', 'name':'desktop_actions', 'call_id':'shortcut',
            'arguments':json.dumps({'actions':[{'action':'list_shortcuts','app':'Panels','value':None}]})}


class MissingPage(AtspiBrowser):
    error = RuntimeError
    def __init__(self):
        self.roles = SimpleNamespace(DOCUMENT_WEB='document')
        self.states = SimpleNamespace(ACTIVE='active', VISIBLE='visible', SHOWING='showing')
        self.window = lambda *args:(18, object())
        self.walk = lambda *args, **kwargs: []
        self.has_states = lambda *args:True


class FallbackTests(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.events = []
        self.service = Service(Store(Path(root.name)), self.events.append, environment_key='fixture')
        self.addCleanup(self.service.close)
        self.service.config.update(enabled=True, desktop_enabled=True, auto_memory=False, visual_enabled=False)
        self.service.app_view = AppView(focus=lambda:Focus('fixture','Example',0),
            backend_factory=Mock(side_effect=AccessibilityUnavailable('Accessibility module is missing.')))
        self.service.browser = BrowserActions(self.service.files, backend_factory=MissingPage)

    def until(self, predicate):
        end = time.monotonic() + 3
        while time.monotonic() < end:
            self.service.pump()
            value = predicate()
            if value:
                return value
            time.sleep(.005)
        self.fail('Expected worker or provider result did not arrive.')

    def event(self, kind):
        return self.until(lambda: next((e for e in reversed(self.events) if e['type'] == kind), None))

    def authorize(self, allowed):
        task = self.event('project_request')['task']
        self.service.command({'type':'project_authorized', 'task':task, 'allowed':allowed})

    def test_chat_continues_from_an_absent_native_interface_to_shortcut_discovery(self):
        results = []
        def provider(*args, **options):
            outputs = [json.loads(item['output']) for item in options.get('file_items', [])
                       if item['type'] == 'function_call_output']
            results.append(outputs)
            if len(outputs) == 2:
                return {'reply':'Read the available panel shortcuts.', 'identity':''}
            return Responses.extract({'status':'completed','output':[SHORTCUT if outputs else APP]})
        self.service.provider = Mock(request=provider)
        self.service.request('Find the panel controls or their shortcuts.', client_id=8)
        self.authorize(True)
        desktop = self.event('desktop_request')
        self.assertEqual(desktop['actions'][0]['action'], 'list_shortcuts')
        self.assertEqual(desktop['client_id'], 8)
        self.assertEqual(results[1][0]['status'], 'observation_unavailable')
        self.assertNotIn('visual',results[1][0]['summary'])
        self.service.command({'type':'desktop_result','task':desktop['task'],
                              'success':True,'summary':'Toggle left panel: Super+BracketLeft'})
        self.assertEqual(self.event('reply')['text'], 'Read the available panel shortcuts.')

    def voice_session(self):
        socket, audio = Socket(), []
        def audio_factory(capture, failure, **kwargs):
            audio.append(Audio(capture, failure))
            return audio[-1]
        self.service.voice_factory = lambda emit, transcript: LiveVoice(
            emit, transcript, connect=lambda key:socket, audio_factory=audio_factory)
        self.service.start_voice(client_id=9)
        self.until(lambda: socket.sent)
        socket.event('session.started', session={'id':'fixture'})
        self.until(lambda: self.service.voice.session.ready and audio)
        audio[0].capture(b'\x16\x16'*480)
        socket.event('session.input_transcript.delta',delta='Find the window controls or an equivalent shortcut.')
        self.until(lambda: self.service.voice_user_request)
        return socket

    def output(self, socket, identifier):
        item = self.until(lambda:next((e['item'] for e in socket.sent if e.get('item',{}).get('call_id') == identifier),None))
        return json.loads(item['output'])

    @staticmethod
    def send(socket, item):
        socket.event('response.event',event={'type':'response.output_item.done','item':item})

    def test_voice_can_choose_another_tool_without_repeating_the_spoken_request(self):
        socket = self.voice_session()
        self.send(socket, PAGE)
        self.authorize(True)
        result = self.output(socket,'inspect')
        self.assertEqual(result['status'], 'observation_unavailable')
        self.send(socket, SHORTCUT)
        desktop = self.event('desktop_request')
        self.assertEqual(desktop['actions'][0]['action'], 'list_shortcuts')
        self.assertEqual(desktop['source'],'voice')
        self.service.command({'type':'desktop_result','task':desktop['task'],'success':True,'summary':'Panel shortcuts found.'})
        self.assertEqual(self.output(socket,'shortcut')['summary'],'Panel shortcuts found.')

    def test_voice_denied_inspection_does_not_authorize_the_next_tool(self):
        socket = self.voice_session()
        self.send(socket, PAGE)
        self.authorize(False)
        self.assertNotIn('status',self.output(socket,'inspect'))
        self.send(socket, SHORTCUT)
        self.assertIn('unavailable',self.output(socket,'shortcut')['summary'])
        self.assertFalse(any(e['type']=='desktop_request' for e in self.events))

    def test_private_ambiguous_and_uncertain_mutation_results_end_the_chat_tool_chain(self):
        self.service.request_response = Mock()
        turn = {'request_id':'one','file_items':[],'file_summary':None}
        def exercise(tool, params):
            self.events.clear()
            self.service.begin_local(params,'Do something in that window.',8,'text','id',turn=turn,tool=tool)
            self.authorize(True)
            reply = self.event('reply')
            self.assertTrue(reply['text'])
            self.service.request_response.assert_not_called()
        self.service.app_view.focus = lambda: Focus('fixture','Authentication',0)
        exercise('inspect_app',json.loads(APP['arguments']))
        backend = MissingPage()
        backend.page = Mock(side_effect=BrowserError('More than one page is visible.'))
        self.service.browser.backend = backend
        exercise('browser_page',json.loads(PAGE['arguments']))
        writes = []
        def changed_before_readback(request, cancel, **kwargs):
            writes.append(request['value'])
            raise AccessibilityUnavailable('The editor interface disappeared during readback.')
        self.service.app_view.dispatch = changed_before_readback
        exercise('inspect_app',{'action':'draft','control':'fixture','value':'Text','query':None})
        self.assertEqual(writes, ['Text'])
        self.assertFalse(turn['file_items'])
