import base64
import json
import queue
import os
import subprocess
import sys
from pathlib import Path
import time
import threading
import unittest
from companion.voice import LiveVoice, PipeWireAudio


def until(predicate):
    end = time.monotonic() + 2
    while not predicate():
        if time.monotonic() > end:
            raise AssertionError('condition did not become true')
        time.sleep(.005)


class Socket:
    def __init__(self):
        self.incoming = queue.Queue()
        self.sent = []
        self.closed = False
    def send(self, raw): self.sent.append(json.loads(raw))
    def recv(self):
        try: return json.dumps(self.incoming.get(timeout=.05))
        except queue.Empty: raise TimeoutError()
    def close(self, **kwargs): self.closed = True
    def event(self, kind, **fields): self.incoming.put(dict(type=kind, **fields))


class Audio:
    def __init__(self, capture, failure):
        self.capture = capture
        self.failure = failure
        self.started = False
        self.stopped = False
        self.muted = False
        self.played = []
    def start(self): self.started = True
    def play(self, data): self.played.append(data)
    def mute(self, value): self.muted = value
    def stop(self): self.stopped = True


class VoiceTests(unittest.TestCase):
    def test_desktop_voice_call_requires_fresh_speech_and_returns_the_verified_result(self):
        calls = []
        from desktop import TOOL
        self.voice.start([], 'Use eligible controls', 'secret', desktop=calls.append, tools=[TOOL])
        until(lambda: self.socket.sent)
        tools = self.socket.sent[0]['session']['delegation']['responses']['tools']
        self.assertEqual(tools[0]['name'], 'desktop_actions')
        self.socket.event('session.started', session={'id':'test'})
        until(lambda: self.voice.session.ready)
        item = {'type':'function_call', 'name':'desktop_actions', 'call_id':'spoken',
                'arguments':'{"actions":[{"action":"set_volume","app":null,"value":30}]}'}
        event = {'type':'response.output_item.done', 'item':item}
        self.socket.event('response.event', event={**event, 'item':{**item,'call_id':'unsolicited'}})
        until(lambda: any(e.get('item',{}).get('call_id') == 'unsolicited' for e in self.socket.sent))
        self.assertFalse(calls)
        self.audio[0].capture(b'\x10\x10' * 240)
        self.socket.event('session.input_transcript.delta', delta='Set volume to 30.')
        self.socket.event('response.event', event=event)
        until(lambda: len(calls) == 1)
        self.voice.desktop_result('spoken', 'Set output volume to 30%.')
        until(lambda: any(e.get('item',{}).get('call_id') == 'spoken' for e in self.socket.sent))
        result = next(e['item'] for e in self.socket.sent if e.get('item',{}).get('call_id') == 'spoken')
        self.assertEqual(json.loads(result['output'])['summary'], 'Set output volume to 30%.')
        self.socket.event('response.event', event=event)
        self.socket.event('session.input_transcript.delta', delta='Pause here.')
        until(lambda: self.words[-1][1] == 'Pause here.')
        self.assertEqual(len(calls), 1)

    def test_voice_can_choose_a_different_tool_after_a_result(self):
        from desktop import TOOL as DESKTOP_TOOL
        from filesystem import TOOL

        calls = []
        self.voice.start([], 'Use file tools', 'secret', desktop=calls.append, tools=[TOOL, DESKTOP_TOOL])
        until(lambda: self.socket.sent)
        tools = self.socket.sent[0]['session']['delegation']['responses']['tools']
        self.assertIn(TOOL, tools)
        self.socket.event('session.started', session={'id':'test'})
        until(lambda: self.voice.session.ready)

        def call(call_id, tool=TOOL):
            item = {'type':'function_call', 'name':tool['name'], 'call_id':call_id}
            self.socket.event('response.event', event={'type':'response.output_item.done', 'item':item})

        self.audio[0].capture(b'\x10\x10' * 240)
        self.socket.event('session.input_transcript.delta', delta='Find my draft and open Files.')
        call('find')
        until(lambda: len(calls) == 1)
        self.voice.desktop_result('find', 'Found the draft.', followup=True)
        call('open', DESKTOP_TOOL)
        until(lambda: len(calls) == 2)
        self.voice.desktop_result('open', 'Opened Files.')
        self.socket.event('session.output_transcript.delta', delta='Files is open.')
        call('late')
        until(lambda: any(e.get('item', {}).get('call_id') == 'late' for e in self.socket.sent))
        self.assertEqual(len(calls), 2)

    def test_idle_voice_announces_terminal_attention_without_authorizing_tools(self):
        from terminal_sessions import TOOL

        calls = []
        self.voice.start([], 'Use eligible controls', 'secret', desktop=calls.append, tools=[TOOL])
        until(lambda: self.socket.sent)
        self.socket.event('session.started', session={'id':'test'})
        until(lambda: self.voice.session.ready)
        self.audio[0].capture(b'\x10\x10' * 240)
        self.socket.event('session.input_transcript.delta', delta='Test the project.')
        until(lambda: self.words)
        message = 'Project tests need your approval.'
        self.assertFalse(self.voice.announce_terminal_attention(message))
        self.now += 3
        self.assertTrue(self.voice.announce_terminal_attention(message))
        until(lambda: any(event['type'] == 'response.create' for event in self.socket.sent))
        event = next(event for event in self.socket.sent if event['type'] == 'response.item.create')
        item = event['item']
        self.assertEqual(item['role'], 'developer')
        self.assertIn(message, item['content'][0]['text'])
        self.assertFalse(self.voice.announce_terminal_attention(message))
        self.socket.event('error', error={'client_event_id':event['event_id'], 'code':'invalid_event'})

        def call(identifier):
            item = {'type':'function_call', 'name':TOOL['name'], 'call_id':identifier}
            self.socket.event('response.event', event={'type':'response.output_item.done', 'item':item})

        call('from-notice')
        until(lambda: any(event.get('item', {}).get('call_id') == 'from-notice' for event in self.socket.sent))
        self.assertEqual(calls, [])
        self.audio[0].capture(b'\x10\x10' * 240)
        self.socket.event('session.input_transcript.delta', delta='Open it for me.')
        call('user-takeover')
        until(lambda: len(calls) == 1)
        self.assertEqual(calls[0]['call_id'], 'user-takeover')

    def setUp(self):
        self.now = 100.
        self.events, self.words, self.audio = [], [], []
        self.socket = Socket()
        def audio(capture, failure, **options):
            value = Audio(capture, failure)
            value.rate = options.get('rate', 24000)
            self.audio.append(value)
            return value
        self.voice = LiveVoice(self.events.append, lambda role, text: self.words.append((role, text)),
            connect=lambda key: self.socket, audio_factory=audio, clock=lambda: self.now)
    def tearDown(self):
        self.voice.stop('test')
        self.socket.event('session.closed', usage={'seconds': 0})
    def start(self):
        self.voice.start([{'role':'user','text':'Hello'}], 'Be kind', 'secret', 'gpt-5.6-luna')
        until(lambda: self.socket.sent)
    def ready(self):
        self.start()
        self.socket.event('session.started', session={'id':'test'})
        until(lambda: self.voice.session.ready)
    def test_speaking_tracks_output_playback_and_drains_without_session_stop(self):
        self.ready()
        self.socket.event('session.output_audio.delta', delta=base64.b64encode(b'\x00\x00'*24000).decode())
        until(lambda: sum(map(len, self.audio[0].played)) == 48000)
        until(lambda: any(e.get('state') == 'speaking' for e in self.events))
        self.now += 1.1
        until(lambda: next((e.get('state') for e in reversed(self.events) if e['type'] == 'voice'), None) == 'listening')
        self.assertFalse(self.audio[0].stopped)

    def test_rapid_long_reply_plays_in_order_and_manual_talk_stays_open(self):
        self.ready()
        chunks = [bytes([index, 0]) * 2400 for index in range(80)]
        for chunk in chunks:
            self.socket.event('session.output_audio.delta', delta=base64.b64encode(chunk).decode())
        until(lambda: len(self.audio[0].played) == len(chunks))
        self.assertEqual(self.audio[0].played, chunks)
        self.now += 9
        until(lambda: not self.voice.session.speaking)
        self.assertFalse(self.audio[0].stopped)

    def test_stop_works_while_playback_queue_is_full(self):
        self.ready()
        # Use the real bounded playback queue with no consumer until Stop.
        audio = PipeWireAudio(None, None)
        audio.output = queue.Queue(maxsize=1)
        self.voice.session.audio = audio
        pcm = base64.b64encode(b'\x01\0' * 4800).decode()
        self.socket.event('session.output_audio.delta', delta=pcm)
        until(lambda: any(event.get('state') == 'speaking' for event in self.events))
        self.assertTrue(audio.output.full())
        self.voice.stop()
        self.assertTrue(audio.done.is_set())
        self.socket.event('session.closed', usage={'seconds': 2})
        until(self.voice.session.done.is_set)
        self.assertTrue(audio.output.empty())

    def test_provider_close_drains_audio_without_capturing_more(self):
        self.ready()
        pcm = base64.b64encode(b'\x01\0' * 4800).decode()
        self.socket.event('session.output_audio.delta', delta=pcm)
        self.socket.event('session.closed', usage={'seconds': 2}, reason='expired')
        until(lambda: any(event.get('draining') for event in self.events))
        self.assertTrue(self.audio[0].muted)
        self.assertFalse(self.audio[0].stopped)
        self.assertEqual(len(self.audio[0].played), 2)
        self.now += .21
        until(lambda: self.events[-1].get('state') == 'stopped')
        self.assertTrue(self.audio[0].stopped)
        self.assertEqual(self.events[-1]['reason'], 'expired')

    def test_meter_emits_bounded_levels_for_the_current_audio_source(self):
        self.ready()
        self.audio[0].capture(b'\x88\x13' * 240)
        self.audio[0].capture(b'\xff\x7f' * 240)
        until(lambda: any(e['type'] == 'voice_level' for e in self.events))
        self.assertEqual([e for e in self.events if e['type'] == 'voice_level'], [
            {'type': 'voice_level', 'source': 'input', 'level': 50},
        ])

        self.voice.mute(True)
        self.now += .1
        self.audio[0].capture(b'\xff\x7f' * 240)
        self.socket.event('session.output_audio.delta', delta=base64.b64encode(b'\xff\x7f' * 2400).decode())
        until(lambda: any(e.get('source') == 'output' for e in self.events))
        self.assertEqual([e for e in self.events if e['type'] == 'voice_level'], [
            {'type': 'voice_level', 'source': 'input', 'level': 50},
            {'type': 'voice_level', 'source': 'output', 'level': 100},
        ])
        self.assertTrue(self.audio[0].muted)

    def test_explicit_screen_shares_only_with_responses_backend(self):
        self.ready()
        self.assertFalse(any(event['type'] == 'response.item.create' for event in self.socket.sent))
        self.voice.share_image('/9j/AA==')
        until(lambda: any(event['type'] == 'response.create' for event in self.socket.sent))
        events = [event for event in self.socket.sent if event['type'] in ('response.item.create', 'response.create')]
        self.assertEqual([event['type'] for event in events], ['response.item.create', 'response.create'])
        self.assertEqual(events[0]['item']['content'][1]['image_url'], 'data:image/jpeg;base64,/9j/AA==')
        self.assertFalse(self.voice.session.image_pending)

    def test_only_one_screen_can_be_queued_at_a_time(self):
        self.ready()
        with self.voice.session.lock:
            self.voice.session.image_pending = True
        with self.assertRaises(ValueError): self.voice.share_image('/9j/AA==')
        self.assertFalse(any(event['type'] == 'response.item.create' for event in self.socket.sent))
        with self.voice.session.lock:
            self.voice.session.image_pending = False

    def test_screen_sharing_requires_a_ready_and_open_session(self):
        with self.assertRaises(ValueError): self.voice.share_image('/9j/AA==')
        self.start()
        with self.assertRaises(ValueError): self.voice.share_image('/9j/AA==')
        self.voice.stop('user')
        with self.assertRaises(ValueError): self.voice.share_image('/9j/AA==')
        self.assertFalse(any(event['type'] == 'response.item.create' for event in self.socket.sent))

    def test_empty_audio_does_not_signal_speaking(self):
        self.ready()
        self.socket.event('session.output_audio.delta', delta='')
        time.sleep(.1)
        self.assertFalse(any(e.get('state') == 'speaking' for e in self.events))

    def test_sends_documented_configuration(self):
        self.start()
        config = self.socket.sent[0]
        self.assertEqual(config['type'], 'session.start')
        self.assertEqual(config['session']['model'], 'gpt-live-1')
        self.assertEqual(config['session']['audio']['format'], {'type':'audio/pcm','rate':24000})
        self.assertEqual(config['session']['delegation']['responses']['tools'], [])
        self.assertEqual(config['session']['input'][0]['content'][0]['text'], 'Hello')
    def test_talk_preserves_early_audio_and_sends_it_only_after_ack(self):
        self.start()
        until(lambda: any(e.get('capturing') for e in self.events))
        opening = b'\x10\x10' * 7200
        for offset in range(0, len(opening), 4800):
            self.audio[0].capture(opening[offset:offset + 4800])
        self.assertEqual([event['type'] for event in self.socket.sent], ['session.start'])
        self.socket.event('session.started')
        until(lambda: self.voice.session.ready)
        live = b'next'
        self.audio[0].capture(live)
        until(lambda: len(self.socket.sent) == 5)
        audio = [base64.b64decode(event['audio']) for event in self.socket.sent[1:]]
        self.assertEqual(b''.join(audio), opening + live)
        self.assertFalse(self.voice.session.startup_pcm)

    def test_mute_discards_opening_audio_before_ack(self):
        self.start()
        until(lambda: any(e.get('capturing') for e in self.events))
        self.audio[0].capture(b'opening!')
        self.voice.mute(True)
        self.socket.event('session.started')
        until(lambda: self.voice.session.ready)
        self.voice.mute(False)
        self.audio[0].capture(b'live')
        until(lambda: len(self.socket.sent) == 2)
        self.assertEqual(base64.b64decode(self.socket.sent[-1]['audio']), b'live')

    def test_streams_pcm_and_exact_transcript_fragments(self):
        self.ready()
        self.audio[0].capture(b'\x01\x02\x03')
        self.audio[0].capture(b'\x04')
        until(lambda: len(self.socket.sent) >= 3)
        chunks = [base64.b64decode(e['audio']) for e in self.socket.sent if e['type']=='session.input_audio.append']
        self.assertEqual(b''.join(chunks), b'\x01\x02\x03\x04')
        self.socket.event('session.output_audio.delta', delta=base64.b64encode(b'ab').decode())
        self.socket.event('session.input_transcript.delta', delta=' Hi')
        until(lambda: self.words)
        self.assertEqual(self.words, [('user',' Hi')])
        self.assertEqual(self.audio[0].played, [b'ab'])

    def test_des_utterance_waits_for_live_ack_and_precedes_the_new_microphone(self):
        prefix = b'open files before Des, continue after Des!'
        self.voice.start([], 'You are Des', 'key', wake_audio=prefix)
        until(lambda: self.socket.sent)
        self.assertEqual(self.socket.sent[0]['session']['audio']['format']['rate'], 16000)
        self.assertFalse(self.audio)
        self.assertFalse(any(e['type'] == 'session.input_audio.append' for e in self.socket.sent))
        self.socket.event('session.started', session={'id':'test'})
        until(lambda: self.audio and self.audio[0].started)
        self.assertEqual(self.audio[0].rate, 16000)
        until(lambda: not self.audio[0].muted)
        self.audio[0].capture(b'next')
        until(lambda: sum(e['type'] == 'session.input_audio.append' for e in self.socket.sent) == 2)
        audio = [base64.b64decode(e['audio']) for e in self.socket.sent if e['type'] == 'session.input_audio.append']
        self.assertEqual(b''.join(audio), prefix + b'next')
    def test_stop_immediately_stops_audio_and_rejects_late_events(self):
        self.ready()
        self.voice.stop('parent_closed')
        self.assertTrue(self.audio[0].stopped)
        self.socket.event('session.output_audio.delta', delta='YWI=')
        self.socket.event('session.input_transcript.delta', delta='late')
        self.socket.event('session.closed', usage={'seconds':15})
        until(lambda: self.socket.closed)
        self.assertFalse(self.audio[0].played)
        self.assertFalse(self.words)
        until(lambda: self.events and self.events[-1]['state'] == 'stopped')
        self.assertTrue(self.events[-1]['finalized'])
        self.assertEqual(self.events[-1]['usage_seconds'], 15)
    def test_manual_voice_remains_open_past_the_old_one_hour_cutoff(self):
        self.ready()
        self.voice.keep()
        self.now += 3601
        time.sleep(.15)
        self.assertFalse(self.audio[0].stopped)
        self.assertNotIn('remaining', self.events[-1])
        self.audio[0].capture(b'ab')
        until(lambda: any(e['type'] == 'session.input_audio.append' for e in self.socket.sent))
        self.voice.stop()
        self.assertTrue(self.audio[0].stopped)

    def test_voice_stays_open_through_silence_by_default(self):
        self.ready()
        self.now += 120
        time.sleep(.15)
        self.assertFalse(self.audio[0].stopped)
        self.assertTrue(self.voice.session.kept)
    def test_provider_expiry_explains_how_to_continue(self):
        self.ready()
        self.socket.event('session.closed', reason='expired', usage={'seconds':900})
        until(lambda: self.events and self.events[-1]['state'] == 'stopped')
        self.assertEqual(self.events[-1]['reason'], 'expired')
        self.assertIn('Start voice again', self.events[-1]['message'])
    def test_missing_start_acknowledgement_stops_and_discards_local_audio(self):
        self.start()
        until(lambda: any(e.get('capturing') for e in self.events))
        self.audio[0].capture(b'opening!')
        self.now += self.voice.STARTUP_TIMEOUT
        until(lambda: self.voice.session.closing and self.audio[0].stopped)
        self.now += self.voice.FINALIZE_TIMEOUT
        until(lambda: self.events and self.events[-1].get('state') == 'stopped')
        self.assertEqual(self.events[-1]['reason'], 'startup_timeout')
        self.assertIn('took too long', self.events[-1]['message'])
        self.assertFalse(self.voice.session.startup_pcm)
        self.assertEqual([event['type'] for event in self.socket.sent], ['session.start'])

    def test_followup_waits_for_playback_duration_and_keep_disables_idle(self):
        self.ready()
        self.voice.session.kept = False
        self.socket.event('session.output_audio.delta', delta=base64.b64encode(b'\x00\x00'*24000).decode())
        until(lambda: sum(map(len, self.audio[0].played)) == 48000)
        self.now += 12
        time.sleep(.15)
        self.assertFalse(self.audio[0].stopped)
        self.now += 2
        until(lambda: self.audio[0].stopped)
    def test_usage_is_cumulative_and_error_redacts_provider_message(self):
        self.ready()
        self.socket.event('session.usage.updated', usage={'seconds':12})
        self.socket.event('session.usage.updated', usage={'seconds':15})
        self.socket.event('error', error={'message':'secret'})
        until(lambda: self.audio[0].stopped)
        until(lambda: self.events and self.events[-1]['reason'] == 'provider_error')
        self.assertEqual(self.events[-1]['usage_seconds'], 15)
        self.assertNotIn('secret', json.dumps(self.events))
        self.assertFalse(self.events[-1]['finalized'])
    def test_provider_rejection_reports_safe_action_without_provider_text(self):
        self.ready()
        self.socket.event('error', error={'type':'invalid_request_error',
            'code':'responses_validation_failed', 'message':'private-api-key',
            'param':'private-provider-body'})
        until(lambda: self.events and self.events[-1]['reason'] == 'provider_error')
        self.assertIn('backend model', self.events[-1]['message'])
        self.assertNotIn('private-api-key', json.dumps(self.events))
        self.assertNotIn('private-provider-body', json.dumps(self.events))

    def test_audio_start_failure_reports_audio_error_and_stops_partial_devices(self):
        class FailedAudio(Audio):
            def start(self):
                raise FileNotFoundError('private-provider-body')
        audio = FailedAudio(None, None)
        self.voice.audio_factory = lambda *args: audio
        self.voice.start([], 'Be kind', 'secret')
        until(lambda: self.events and self.events[-1]['reason'] == 'audio_error')
        self.assertTrue(audio.stopped)
        self.assertEqual(self.events[-1]['reason'], 'audio_error')
        self.assertIn('PipeWire', self.events[-1]['message'])
        self.assertNotIn('private-provider-body', json.dumps(self.events))

    def test_muting_stops_local_capture_and_resume_is_explicit(self):
        self.ready()
        self.voice.mute(True)
        self.assertTrue(self.audio[0].muted)
        before = len(self.socket.sent)
        self.audio[0].capture(b'ab')
        time.sleep(.05)
        self.assertEqual(len(self.socket.sent), before)
        self.voice.mute(False)
        self.assertFalse(self.audio[0].muted)
    def test_replaced_session_cannot_emit_stale_state_or_transcripts(self):
        self.ready()
        old = self.voice.session
        replacement = Socket()
        self.voice.connect = lambda key: replacement
        self.voice.start([], 'new identity', 'secret', 'gpt-5.6-luna')
        until(lambda: replacement.sent and self.events[-1].get('capturing'))
        count = len(self.events)
        self.voice._receive(old, {'type':'session.closed', 'usage':{'seconds':99}})
        self.assertEqual(len(self.events), count)
        replacement.event('session.closed', usage={'seconds':0})

    def test_keep_disables_idle_but_does_not_restart_closed_session(self):
        self.ready()
        self.voice.keep()
        self.now += 60
        time.sleep(.15)
        self.assertFalse(self.audio[0].stopped)
        self.voice.stop('user')
        self.voice.keep()
        self.assertTrue(self.audio[0].stopped)

    def test_backend_usage_deduplicates_completions_and_tracks_pending_work(self):
        self.ready()
        self.socket.event('response.event', event={'type':'response.created','response':{'id':'r1'}})
        until(lambda: self.voice.session.pending_responses)
        self.now += 40
        time.sleep(.15)
        self.assertFalse(self.audio[0].stopped)
        event = {'type':'response.completed','response':{'id':'r1','usage':{'total_tokens':12}}}
        self.socket.event('response.event', event=event)
        self.socket.event('response.event', event=event)
        until(lambda: self.voice.session.backend_usage)
        time.sleep(.05)
        self.assertEqual(self.voice.session.backend_usage['total_tokens'],12)

    def test_late_started_after_stop_does_not_reopen_microphone_or_send_local_audio(self):
        self.start()
        until(lambda: any(e.get('capturing') for e in self.events))
        self.audio[0].capture(b'opening!')
        self.voice.stop('parent_closed')
        self.socket.event('session.started', session={'id':'late'})
        time.sleep(.1)
        self.assertTrue(self.audio[0].stopped)
        self.assertFalse(self.voice.session.ready)
        self.assertEqual([event['type'] for event in self.socket.sent], ['session.start'])

    def test_blocked_ui_callback_cannot_prevent_explicit_stop(self):
        gate = threading.Event()
        entered = threading.Event()
        def emit(event):
            if event['state'] == 'listening':
                entered.set()
                gate.wait(3)
            self.events.append(event)
        self.voice.emit = emit
        self.ready()
        until(entered.is_set)
        try:
            self.voice.stop()
            self.assertTrue(self.audio[0].stopped)
            self.now += self.voice.FINALIZE_TIMEOUT
            until(lambda: self.voice.session.done.is_set())
        finally:
            gate.set()

    @unittest.skipUnless(sys.platform == 'linux', 'Linux parent-death lifecycle')
    def test_audio_helper_dies_when_parent_is_killed(self):
        path = str(Path(__file__).with_name('voice.py').resolve())
        code = ("import os, subprocess, sys, time; "
                "p=subprocess.Popen([sys.executable,sys.argv[1],'--audio-child',str(os.getpid()),'/bin/sleep','60']); "
                "print(p.pid,flush=True); time.sleep(60)")
        parent = subprocess.Popen([sys.executable, '-c', code, path], stdout=subprocess.PIPE, text=True)
        pid = int(parent.stdout.readline())
        try:
            until(lambda: Path('/proc', str(pid), 'comm').read_text().strip() == 'sleep')
            parent.kill()
            parent.wait(timeout=1)
            def dead():
                try: return Path('/proc',str(pid),'stat').read_text().split()[2] == 'Z'
                except (FileNotFoundError, ProcessLookupError): return True
            until(dead)
        finally:
            parent.kill()
            parent.wait(timeout=1)
            parent.stdout.close()
            try: os.kill(pid, 9)
            except ProcessLookupError: pass

    def test_stalled_audio_sender_cannot_prevent_explicit_stop(self):
        self.ready()
        gate = threading.Event()
        entered = threading.Event()
        original = self.socket.send
        def send(raw):
            if json.loads(raw)['type'] == 'session.input_audio.append':
                entered.set()
                gate.wait(3)
            original(raw)
        self.socket.send = send
        self.audio[0].capture(b'ab')
        until(entered.is_set)
        try:
            self.voice.keep()
            self.voice.stop()
            self.assertTrue(self.audio[0].stopped)
            self.now += self.voice.FINALIZE_TIMEOUT
            until(lambda: self.voice.session.done.is_set())
        finally:
            gate.set()

    def test_audio_backlog_is_bounded_and_overflow_stops_session(self):
        self.ready()
        gate = threading.Event()
        original = self.socket.send
        def send(raw):
            if json.loads(raw)['type'] == 'session.input_audio.append': gate.wait(2)
            original(raw)
        self.socket.send = send
        try:
            for _ in range(100): self.audio[0].capture(b'ab')
            until(lambda: self.audio[0].stopped)
            until(lambda: self.events and self.events[-1]['reason'] == 'audio_overflow')
            self.assertLessEqual(self.voice.session.outgoing.qsize(), 40)
        finally:
            gate.set()

    def test_terminal_usage_must_be_valid_before_finalized_accounting(self):
        for usage in (None, {}, {'seconds':-1}, {'seconds':'12'}, {'seconds':True}, {'seconds':float('nan')}):
            with self.subTest(usage=usage):
                self.socket = Socket()
                self.voice.connect = lambda key: self.socket
                self.ready()
                self.socket.event('session.usage.updated', usage={'seconds':12})
                until(lambda: self.voice.session.usage == 12)
                if usage is None:
                    self.socket.event('session.closed', reason='connection_lost')
                else:
                    self.socket.event('session.closed', usage=usage, reason='expired')
                until(lambda: self.voice.session.done.is_set())
                until(lambda: self.events and self.events[-1]['state'] == 'stopped')
                self.assertFalse(self.events[-1]['finalized'])
                self.assertEqual(self.events[-1]['usage_seconds'], 12)

    def test_accepted_transcript_drains_before_terminal_event(self):
        gate = threading.Event()
        entered = threading.Event()
        delivered = []
        def emit(event):
            if event['state'] == 'listening':
                entered.set()
                gate.wait(2)
            delivered.append(('event',event['state']))
        self.voice.emit = emit
        self.voice.transcript = lambda role,text: delivered.append((role,text))
        self.ready()
        until(entered.is_set)
        try:
            self.socket.event('session.output_transcript.delta', delta='final utterance')
            self.socket.event('session.closed', usage={'seconds':3})
            until(lambda: self.voice.session.done.is_set())
        finally:
            gate.set()
        until(lambda: ('event','stopped') in delivered)
        self.assertIn(('assistant','final utterance'), delivered)
        self.assertLess(delivered.index(('assistant','final utterance')), delivered.index(('event','stopped')))

    def test_timeout_marks_finalization_unconfirmed(self):
        self.ready()
        self.voice.stop('user')
        self.now += 3
        until(lambda: self.socket.closed)
        until(lambda: self.events and self.events[-1]['state'] == 'stopped')
        self.assertFalse(self.events[-1]['finalized'])
        self.assertEqual(self.events[-1]['state'], 'stopped')

if __name__ == '__main__': unittest.main()

class ConnectionDiagnosticTests(unittest.TestCase):
    def failed_connection(self, error):
        events, devices = [], []
        def connect(key):
            raise error
        voice = LiveVoice(events.append, lambda *args: None, connect=connect,
            audio_factory=lambda *args: devices.append(args))
        voice.start([], '', 'private-api-key')
        until(lambda: events and events[-1]['state'] == 'stopped')
        self.assertFalse(devices)
        encoded = json.dumps(events)
        self.assertNotIn('private-api-key', encoded)
        self.assertNotIn('private-provider-body', encoded)
        self.assertTrue(events[-1]['finalized'])
        self.assertEqual(events[-1]['usage_seconds'], 0)
        return events[-1]

    def test_handshake_status_gives_safe_action_without_headers_or_body(self):
        import websocket
        for status, action in [(401, 'API key'), (403, 'access'), (404, 'endpoint'),
                               (429, 'billing'), (503, 'try again'), (418, 'HTTP 418')]:
            with self.subTest(status=status):
                error = websocket.WebSocketBadStatusException('private-api-key', status,
                    resp_headers={'Authorization':'private-api-key'}, resp_body='private-provider-body')
                event = self.failed_connection(error)
                self.assertIn(action, event['message'])
                self.assertIn(str(status), event['message'])

    def test_forbidden_handshake_explains_access_and_network_checks(self):
        import websocket
        event = self.failed_connection(websocket.WebSocketBadStatusException(
            'private-provider-body', 403))
        self.assertIn('project permissions', event['message'])
        self.assertIn('network', event['message'])
        self.assertIn('before audio started', event['message'])

    def test_local_dependency_network_tls_and_timeout_have_distinct_actions(self):
        import socket
        import ssl
        import websocket
        for error, action in [
                (ModuleNotFoundError('private-api-key'), 'python3-websocket'),
                (ssl.SSLError('private-api-key'), 'certificate'),
                (socket.gaierror('private-api-key'), 'DNS'),
                (websocket.WebSocketAddressException('private-api-key'), 'DNS'),
                (TimeoutError('private-api-key'), 'timed out'),
                (websocket.WebSocketTimeoutException('private-api-key'), 'timed out'),
                (OSError('private-api-key'), 'connection'),
                (ValueError('private-provider-body'), 'connection')]:
            with self.subTest(error=type(error).__name__):
                self.assertIn(action, self.failed_connection(error)['message'])

    def test_uncertain_start_send_failure_leaves_provider_usage_unconfirmed(self):
        events = []
        class FailingSend(Socket):
            def send(self, raw):
                raise OSError('private-api-key')
        voice = LiveVoice(events.append, lambda *args: None, connect=lambda key: FailingSend())
        voice.start([], '', 'private-api-key')
        until(lambda: events and events[-1]['state'] == 'stopped')
        self.assertFalse(events[-1]['finalized'])
        self.assertNotIn('private-api-key', json.dumps(events))

    def test_connection_drop_after_start_leaves_provider_usage_unconfirmed(self):
        events = []
        class DropAfterStart(Socket):
            def recv(self):
                raise OSError('private-api-key')
        voice = LiveVoice(events.append, lambda *args: None, connect=lambda key: DropAfterStart())
        voice.start([], '', 'private-api-key')
        until(lambda: events and events[-1]['state'] == 'stopped')
        self.assertFalse(events[-1]['finalized'])
        self.assertNotIn('private-api-key', json.dumps(events))

class ServiceConnectionTests(unittest.TestCase):
    def test_prestart_failure_preserves_diagnostic_without_counting_a_text_request(self):
        import tempfile
        from service import Service, Store
        with tempfile.TemporaryDirectory() as temp:
            events = []
            def connect(key):
                raise TimeoutError('private-api-key')
            def factory(emit, transcript):
                return LiveVoice(emit, transcript, connect=connect)
            service = Service(Store(Path(temp)/'state'), events.append,
                              environment_key='private-api-key', voice_factory=factory)
            try:
                service.command({'type':'configure', 'enabled':True})
                service.command({'type':'voice_start'})
                def stopped():
                    service.pump()
                    return not service.voice_active
                until(stopped)
                self.assertEqual(service.store.request_count(), 0)
                terminal = [event for event in events if event.get('state') == 'stopped'][-1]
                self.assertTrue(terminal['finalized'])
                self.assertIn('timed out', terminal['message'])
                self.assertNotIn('private-api-key', json.dumps(events))
            finally:
                service.close()

class TransportTimeoutTests(unittest.TestCase):
    def test_handshake_gets_ten_seconds_then_receive_uses_one_second(self):
        from types import SimpleNamespace
        from unittest.mock import patch
        from companion.voice import _connect
        class Transport:
            def settimeout(self, timeout):
                self.timeout = timeout
        transport = Transport()
        calls = []
        def create_connection(url, **kwargs):
            calls.append((url, kwargs))
            return transport
        with patch.dict(sys.modules, {'websocket': SimpleNamespace(create_connection=create_connection)}):
            result = _connect('test-key')
        self.assertIs(result, transport)
        self.assertEqual(calls[0][1]['timeout'], 10)
        self.assertEqual(transport.timeout, 1)
        self.assertEqual(calls[0][1]['redirect_limit'], 0)
        self.assertTrue(calls[0][1].get('suppress_origin', False))
        self.assertEqual(calls[0][0], 'wss://api.openai.com/v1/live/sessions')
        self.assertEqual(calls[0][1]['header'], ['Authorization: Bearer test-key'])
