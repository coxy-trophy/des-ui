import asyncio
from contextlib import asynccontextmanager
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import AsyncMock, patch

import codex_journal
import codex_voice
from service import Service, Store
from voice import LiveVoice


class VoiceSelectionTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.root = Path(self.dir.name) / 'des'
        self.events = []
        self.service = Service(Store(self.root), self.events.append, environment_key='')
        self.cmd('configure', enabled=True)

    def tearDown(self):
        self.service.close()
        self.dir.cleanup()

    def cmd(self, kind, **fields):
        self.service.command({'type':kind, 'id':4, **fields})

    def test_settings_keep_one_personality_journal_and_history_across_routes(self):
        self.cmd('identity', text='Start with Copper Fox.')
        self.cmd('remember', text='The workshop mascot is a silver otter.')
        self.service.store.message('user','Our earlier project is called Violet Rail.')
        self.cmd('voice_start')
        self.assertIn('API key', self.events[-2]['message'] if self.events[-1]['type']=='state' else self.events[-1]['message'])
        self.cmd('configure', api_key='api-test', desktop_enabled=True)
        self.assertEqual(self.service.config['voice_provider'], 'api')
        with patch.object(LiveVoice, '_launch') as launch:
            self.cmd('voice_start')
            config, key, *_ = launch.call_args.args
            self.assertEqual((key, config['model']), ('api-test', 'gpt-live-1'))
            self.assertIn('Copper Fox', config['instructions'])
            self.assertIn('silver otter', config['instructions'])
            self.assertIn('Violet Rail', json.dumps(config['input']))
            self.cmd('configure', voice_provider='codex', api_key='')
            self.service.codex_voices = ['maple']
            self.cmd('configure', codex_voice='maple')
            self.cmd('voice_start')
            config, credential, callback, tools, *_ = launch.call_args.args
            self.assertIsInstance(self.service.voice, codex_voice.CodexVoice)
            self.assertIsNone(credential)
            self.assertEqual(config['voice'], 'maple')
            self.assertIsNotNone(callback)
            self.assertEqual({tool['name'] for tool in tools}, {'memory_notes','recall_conversation'})
            for text in ('Copper Fox','silver otter','Violet Rail','Automatic memory is off'):
                self.assertIn(text, json.dumps(config['items']))
            self.assertIsNone(self.service.voice_client_id)
            self.service.voice.transcript('assistant', 'Copper Fox, the otter is silver.')
            self.service.pump()
            self.cmd('configure', voice_provider='api', api_key='api-test')
            self.cmd('voice_start')
            self.assertIn('the otter is silver', json.dumps(launch.call_args.args[0]['input']))
            self.cmd('configure', voice_provider='codex', api_key='')
        self.service.close()
        self.service = Service(Store(self.root), self.events.append, environment_key='')
        self.assertEqual((self.service.config['voice_provider'], self.service.config['codex_voice']), ('codex','maple'))
        self.assertFalse(self.service.key)
        self.cmd('send', text='Hello')
        self.assertTrue(any('API key' in e.get('message','') for e in self.events))

    def test_private_or_disabled_automatic_memory_never_reaches_classifier(self):
        self.cmd('configure', voice_provider='codex')
        with patch('codex_journal.memory_candidates', side_effect=AssertionError):
            self.service.queue_memory('My model train is purple.', 'voice')
            self.cmd('configure', auto_memory=True)
            self.service.queue_memory('My private model train is purple.', 'voice')
            self.assertFalse(self.service.memory_jobs)
            self.assertFalse(self.service.memory_working)

    def test_voice_wake_gate_and_provider_switch_revoke_authority(self):
        from unittest.mock import Mock
        listener = Mock()
        self.service.wake_factory = lambda emit:listener
        self.cmd('configure', voice_provider='codex', wake_enabled=True)
        self.cmd('wake_gate', allowed=True)
        self.service.pump()
        listener.start.assert_called_once()
        self.service.on_wake(self.service.wake_generation, 'utterance', b'\x01\x02'*1600)
        with patch.object(LiveVoice, '_launch') as launch:
            self.cmd('voice_start', wake_id=self.service.wake_generation)
            self.assertEqual(launch.call_args.args[-2:], (b'\x01\x02'*1600,16000))
            generation = self.service.voice_generation
            self.cmd('configure', voice_provider='api')
            self.service.finish_codex_journal(generation,'stale','call','old words',{})
            self.assertFalse(self.service.voice_active)
            self.assertFalse(self.service.voice_journal_allowed)
            self.assertFalse(self.service.store.memories())


class SignalingTests(unittest.IsolatedAsyncioTestCase):
    async def test_sign_in_selection_and_retired_voice(self):
        for account, choice in [('apiKey','maple'), ('chatgpt','maple'), ('chatgpt','retired'), ('chatgpt','')]:
            sent = []
            async def call(method, params):
                sent.append((method, params))
                return {'account/read':{'account':{'type':account}},
                        'thread/start':{'thread':{'id':'private'}},
                        'thread/realtime/listVoices':{'voices':{'v3':['maple']}},
                        'thread/realtime/start':{}}[method]
            @asynccontextmanager
            async def signal():
                yield call, AsyncMock(return_value='answer'), '/tmp'
            with patch.object(codex_voice, 'signaling', signal):
                if account != 'chatgpt':
                    with self.assertRaises(codex_voice.VoiceError):
                        await codex_voice.negotiate('offer', [], choice)
                    self.assertEqual([m for m,_ in sent], ['account/read'])
                else:
                    answer = await codex_voice.negotiate('offer', [], choice)
                    self.assertEqual(answer,'answer')
                    self.assertEqual(sent[-1][1].get('voice'), 'maple' if choice=='maple' else None)
                    self.assertTrue(sent[-1][1]['clientManagedHandoffs'])
                    self.assertEqual(sent[-1][1]['transport'], {'type':'webrtc','sdp':'offer'})


class JournalIsolationTests(unittest.TestCase):
    def test_only_nonexecuting_sample_receives_speech_and_attempted_tool_call_is_rejected(self):
        requests = []
        async def call(method, params):
            requests.append((method, params))
            return {'account/read':{'account':{'type':'chatgpt'}},'thread/start':{'thread':{'id':'thread'}},
                    'turn/start':{'turn':{'id':'turn'}},'thread/sample':{'text':None}}[method]
        @asynccontextmanager
        async def signal():
            yield call, None, '/tmp'
        with patch.object(codex_journal,'signaling',signal), self.assertRaises(ValueError):
            codex_journal.memory_candidates('My purple train is special.')
        self.assertNotIn('purple train', json.dumps(requests[:-1]))
        self.assertEqual(requests[-1][0], 'thread/sample')
        self.assertTrue(requests[-1][1]['disableMcp'])
        self.assertIn('purple train', requests[-1][1]['prompt'])
