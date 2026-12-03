import array
import asyncio
from contextlib import asynccontextmanager
import json
import math
from types import SimpleNamespace
from pathlib import Path
import tempfile
import unittest
from unittest.mock import AsyncMock, Mock, patch

import codex_journal
import codex_voice
from service import Service, Store
from voice import LiveVoice, _Session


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
            config, key, _, api_tools, *_ = launch.call_args.args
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
            self.assertEqual({tool['name'] for tool in tools}, {tool['name'] for tool in api_tools})
            for text in ('Copper Fox','silver otter','Violet Rail','Automatic memory is off'):
                self.assertIn(text, json.dumps(config['items']))
            self.assertEqual(self.service.voice_client_id, 4)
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

    def test_codex_dispatch_binds_client_and_rechecks_permissions_and_turn(self):
        self.cmd('configure', voice_provider='codex', desktop_enabled=True)
        with patch.object(LiveVoice, '_launch'):
            self.cmd('voice_start')
        voice = self.service.voice
        session = voice.session = _Session(0, {}, ready=True, desktop_allowed=True, desktop_call_id='call')
        voice.completed_turn = ('turn', 'inspect the desktop', True)
        voice.action_turn = 'turn'
        voice.loop = Mock()
        self.service.voice_user_request = 'request'
        self.service.voice_turn_heard = True
        action = {'name':'desktop_actions', 'arguments':{'actions':[{'action':'inspect_desktop','app':None,'value':None}]}}
        def finish():
            self.service.finish_codex_action(self.service.voice_generation, 'request', 'call', 'inspect the desktop', action)
            return [event for event in self.events if event['type'] == 'desktop_request']
        session.muted = True
        self.assertFalse(finish())
        session.desktop_call_id = 'call'
        session.muted = False
        voice.completed_turn = ('other', 'inspect the desktop', True)
        self.assertFalse(finish())
        session.desktop_call_id = 'call'
        voice.completed_turn = ('turn', 'inspect the desktop', True)
        self.assertEqual(finish()[-1]['client_id'], 4)
        self.cmd('voice_stop')
        with patch.object(LiveVoice, '_launch'):
            self.cmd('configure', desktop_enabled=False)
            self.cmd('voice_start')
        self.assertIsNone(self.service.voice_client_id)
        self.assertEqual({tool['name'] for tool,_,_ in self.service.voice_tools}, {'memory_notes','recall_conversation'})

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
            self.service.finish_codex_action(generation,'stale','call','old words',{})
            self.assertFalse(self.service.voice_active)
            self.assertFalse(self.service.voice_journal_allowed)
            self.assertFalse(self.service.store.memories())


class MicrophoneTimingTests(unittest.TestCase):
    def test_quiet_connecting_frames_cannot_delay_the_next_turn(self):
        provider = codex_voice.CodexVoice(lambda _:None, lambda *_:None)
        provider.quiet_bytes = 0
        rate = 24000
        session = SimpleNamespace(rate=rate, startup_pcm=bytearray())
        speech = b'\x02\x00' * (rate//50)  # very quiet, nonzero audio
        silence = bytes(len(speech))
        provider._buffer_capture(session, speech)
        for _ in range(600):  # a twelve-second signaling delay
            provider._buffer_capture(session, silence)
        provider._buffer_capture(session, speech)
        self.assertEqual(bytes(session.startup_pcm), speech + silence*20 + speech)

    def test_live_frames_are_unchanged_and_clearing_the_queue_revokes_all_buffered_audio(self):
        reader = codex_voice.MicrophoneReader(24000)
        frame = bytes([1,2])*480
        queued = bytearray(frame*3)
        self.assertEqual(reader.read(queued), frame)
        with patch.object(reader, '_faster', return_value=frame*10):
            queued.extend(frame*50)
            self.assertEqual(reader.read(queued), frame)
        queued.clear()  # same operation used by mute and stop
        self.assertEqual(reader.read(queued), b'')
        queued.extend(bytes(960))
        self.assertEqual(reader.read(queued), bytes(960))

    def test_voiced_backlog_catches_up_with_its_original_pitch_at_both_rates(self):
        try:
            import av.filter
        except ImportError:
            self.skipTest('optional Codex voice media package unavailable')
        for rate in (16000, 24000):
            tone = array.array('h', [round(3000 * math.sin(i * math.tau * 440 / rate)) for i in range(rate*2)])
            pcm = bytearray(tone.tobytes())
            reader = codex_voice.MicrophoneReader(rate)
            audio = array.array('h')
            while pcm:
                audio.frombytes(reader.read(pcm))
            self.assertLess(len(audio), len(tone)*.85)
            self.assertGreater(len(audio), len(tone)*.65)
            crossings = sum(a <= 0 < b for a,b in zip(audio, audio[1:]))
            self.assertAlmostEqual(crossings * rate / len(audio), 440, delta=10)


class SignalingTests(unittest.IsolatedAsyncioTestCase):
    async def test_sign_in_selection_and_retired_voice(self):
        for account, choice in [(None,'maple'), ('apikey','maple'), ('headers','maple'), ('chatgpt','maple'), ('chatgpt','retired'), ('chatgpt','')]:
            sent = []
            async def call(method, params):
                sent.append((method, params))
                if method == 'getAuthStatus':
                    self.assertEqual(params, {'includeToken':False, 'refreshToken':False})
                return {'getAuthStatus':{'authMethod':account},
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
                    self.assertEqual([m for m,_ in sent], ['getAuthStatus'])
                else:
                    answer = await codex_voice.negotiate('offer', [], choice)
                    self.assertEqual(answer,'answer')
                    self.assertEqual(sent[-1][1].get('voice'), 'maple' if choice=='maple' else None)
                    self.assertTrue(sent[-1][1]['clientManagedHandoffs'])
                    self.assertEqual(sent[-1][1]['transport'], {'type':'webrtc','sdp':'offer'})


class PictureTests(unittest.IsolatedAsyncioTestCase):
    async def test_explicit_picture_disables_actions_and_reads_only_the_matching_spoken_turn(self):
        voice = codex_voice.CodexVoice(lambda _:None, lambda *_:None)
        with patch.object(voice, '_launch'):
            voice.start([], '')
        session = voice.session = _Session(0, {}, ready=True, desktop_allowed=True)
        voice.channel = Mock(readyState='open')
        voice.loop = asyncio.get_running_loop()
        voice.share_image('synthetic')
        self.assertFalse(session.desktop_allowed)
        self.assertEqual(session.outgoing.get_nowait(), ('picture','synthetic'))
        session.speech_at = voice.clock()
        voice.completed_turn = ('turn','What color is it?',True)
        jobs = set()
        with patch.object(codex_journal, 'image_sample', new=AsyncMock(return_value='Magenta')) as sample:
            voice._delegate(session, {'id':'picture-call','user_bidi_turn_id':'turn'},jobs)
            await asyncio.gather(*jobs)
            await asyncio.gather(*jobs)
            await asyncio.sleep(0)
            sample.assert_awaited_once_with('synthetic', 'What color is it?')
        self.assertFalse(voice.request_current('picture-call', 'What color is it?'))
        self.assertIn('Magenta', voice.channel.send.call_args.args[0])
        voice.stop()
        self.assertIsNone(voice.shared_image)


class JournalIsolationTests(unittest.TestCase):
    def test_only_nonexecuting_sample_receives_speech_and_attempted_tool_call_is_rejected(self):
        requests = []
        async def call(method, params):
            requests.append((method, params))
            return {'getAuthStatus':{'authMethod':'chatgpt'},'thread/start':{'thread':{'id':'thread'}},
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
