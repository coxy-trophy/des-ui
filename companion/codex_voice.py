"""Des voice over a ChatGPT-signed-in Codex CLI and a direct WebRTC audio peer."""
import asyncio
import contextlib
from fractions import Fraction
import json
import os
import re
import shutil
from pathlib import Path
import signal
import tempfile

from voice import LiveVoice


class VoiceError(Exception):
    """Only fixed, user-facing diagnostics may leave the signaling boundary."""


def child_env():
    return {k: v for k, v in os.environ.items() if k not in {
        'OPENAI_API_KEY', 'CODEX_API_KEY', 'OPENAI_ADMIN_KEY', 'AZURE_OPENAI_API_KEY',
        'OPENAI_BASE_URL', 'OPENAI_API_BASE', 'CODEX_ACCESS_TOKEN',
    }}


@contextlib.asynccontextmanager
async def signaling():
    executable = shutil.which('codex')
    if not executable:
        raise VoiceError('Install the Codex CLI and sign in with ChatGPT to use Codex voice.')
    with tempfile.TemporaryDirectory(prefix='des-signaling-') as cwd:
        bwrap = shutil.which('bwrap')
        if not bwrap:
            raise VoiceError('Codex voice requires bubblewrap for private session storage.')
        home = Path(os.environ.get('CODEX_HOME') or Path.home()/'.codex').resolve()
        if not home.is_dir():
            raise VoiceError('Sign in with ChatGPT using codex login, then try Talk again.')
        # Codex alone manages its login, including token refresh. Give the CLI a
        # private history/database and hide personal agent configuration. The
        # namespace and its descendants die together, including on worker loss.
        wrapper = [bwrap, '--die-with-parent', '--unshare-pid', '--bind','/','/', '--proc','/proc',
                   '--tmpfs',str(home/'sessions'), '--setenv','CODEX_SQLITE_HOME',cwd]
        # A fresh Codex database also indexes archived threads on startup.
        # Neither history tree belongs to this private signaling session.
        if (home/'archived_sessions').is_dir():
            wrapper.extend(['--tmpfs', str(home/'archived_sessions')])
        if (home/'config.toml').exists():
            empty = Path(cwd)/'empty.toml'
            empty.touch(mode=0o600)
            wrapper.extend(['--ro-bind',str(empty),str(home/'config.toml')])
        process = await asyncio.create_subprocess_exec(
            *wrapper, executable, 'app-server', '--listen', 'stdio://', '-c', 'forced_login_method="chatgpt"',
            '-c', 'project_doc_max_bytes=0', '-c', 'web_search="disabled"',
            '-c', 'log_dir='+json.dumps(cwd), '-c', 'sqlite_home='+json.dumps(cwd),
            '--disable','hooks', '--disable','apps', '--disable','plugins', '--disable','shell_tool',
            '--disable','computer_use', '--disable','browser_use', '--disable','code_mode_host',
            stdin=-1, stdout=-1, stderr=asyncio.subprocess.DEVNULL,
            limit=4*1024*1024, start_new_session=True, env=child_env(), cwd=cwd)
        number = 0
        answer = None

        def send(message):
            process.stdin.write(json.dumps(message).encode() + b'\n')

        async def receive():
            nonlocal answer
            line = await process.stdout.readline()
            if not line:
                raise VoiceError('The Codex app server stopped. Check your Codex installation.')
            event = json.loads(line)
            if 'method' in event and 'id' in event:
                send({'id':event['id'], 'error':{'code':-32601, 'message':'Unavailable in Des voice'}})
            if event.get('method') == 'thread/realtime/sdp':
                answer = event['params']
            if event.get('method') in ('thread/realtime/error', 'thread/realtime/closed'):
                raise VoiceError('Codex could not start realtime voice. Check your sign-in and try again.')
            return event

        async def call(method, params):
            nonlocal number
            number += 1
            send({'id':number, 'method':method, 'params':params})
            while True:
                event = await receive()
                if 'method' not in event and event.get('id') == number:
                    if 'error' in event:
                        raise VoiceError('Codex rejected the voice request. Check your sign-in and realtime CLI support.')
                    return event['result']

        async def sdp(thread):
            while answer is None:
                await receive()
            if answer['threadId'] != thread or not isinstance(answer['sdp'], str):
                raise VoiceError('Codex returned an invalid voice connection.')
            return answer['sdp']

        try:
            await call('initialize', {'clientInfo':{'name':'des_voice','version':'1'},
                                       'capabilities':{'experimentalApi':True}})
            send({'method':'initialized'})
            yield call, sdp, cwd
        finally:
            # Reap signaling and its ordinary subprocesses BEFORE binding the remote
            # peer. A voice handoff can never reach a running local Codex agent.
            with contextlib.suppress(ProcessLookupError):
                os.killpg(process.pid, signal.SIGKILL)
            await process.wait()


async def voice_names(call):
    result = await call('thread/realtime/listVoices', {})
    return [name for name in result['voices'].get('v3', [])
            if isinstance(name, str) and re.fullmatch('[a-z][a-z0-9_-]{0,39}', name)][:128]


def list_voices():
    async def fetch():
        async with signaling() as (call, _, _):
            return await voice_names(call)
    return asyncio.run(asyncio.wait_for(fetch(), 12))


async def signed_in_thread(call, cwd, *, ephemeral):
    # Check only the local login method. Fetching the account profile adds a
    # network round trip before the authenticated realtime handshake.
    status = await call('getAuthStatus', {'includeToken':False, 'refreshToken':False})
    if status.get('authMethod') not in ('chatgpt', 'chatgptAuthTokens'):
        raise VoiceError('Sign in with ChatGPT using codex login, then try Talk again.')
    result = await call('thread/start', {
        'ephemeral':ephemeral, 'cwd':cwd, 'sandbox':'read-only', 'approvalPolicy':'never',
        'environments':[], 'selectedCapabilityRoots':[], 'modelProvider':'openai',
        'baseInstructions':'Return only requested text. Tools and desktop actions are unavailable.',
    })
    return result['thread']['id']


async def negotiate(offer, items, choice):
    async with signaling() as (call, sdp, cwd):
        thread = await signed_in_thread(call, cwd, ephemeral=True)
        options = {}
        if choice and choice in await voice_names(call):
            options['voice'] = choice
        await call('thread/realtime/start', {
            'threadId':thread, 'version':'v3', 'transport':{'type':'webrtc', 'sdp':offer},
            'outputModality':'audio', 'includeStartupContext':False, 'clientManagedHandoffs':True,
            'flushTranscriptTailOnSessionEnd':False, 'initialItems':items, **options,
        })
        return await sdp(thread)


class MicrophoneReader:
    """Read 20 ms packets, preserving pitch when catching up with buffered speech."""
    def __init__(self, rate):
        self.rate = rate
        self.packet_bytes = rate // 50 * 2
        self.processed = 0

    def read(self, pcm):
        if self.processed == 0 and len(pcm) >= self.rate // 2:
            # A busy encoder or a noisy microphone can accumulate speech even
            # without a quiet gap. Catch up in half-second windows. Only touch
            # raw input once, leaving queues under 250 ms byte-for-byte.
            block = min(self.rate, len(pcm))  # at most half a second of mono s16
            try:
                shortened = self._faster(bytes(pcm[:block]))
            except (ImportError, ValueError, OSError):
                # Minimal FFmpeg builds may omit atempo. Keep sending the
                # original PCM on the same connection.
                shortened = pcm[:block]
            pcm[:block] = shortened
            self.processed = len(shortened)
        data = bytes(pcm[:self.packet_bytes])
        del pcm[:len(data)]
        self.processed = max(0, self.processed - len(data))
        return data

    def _faster(self, data):
        from av import AudioFrame
        from av.filter import Graph
        frame = AudioFrame(format='s16', layout='mono', samples=len(data)//2)
        frame.planes[0].update(data)
        frame.sample_rate, frame.time_base, frame.pts = self.rate, Fraction(1, self.rate), 0
        graph = Graph()
        source = graph.add_abuffer(sample_rate=self.rate, format='s16', layout='mono', time_base=frame.time_base)
        tempo = graph.add('atempo', '1.35')
        sink = graph.add('abuffersink')
        source.link_to(tempo)
        tempo.link_to(sink)
        graph.configure()
        source.push(frame)
        source.push(None)
        output = bytearray()
        while True:
            try:
                part = sink.pull()
            except EOFError:
                return output
            output.extend(bytes(part.planes[0])[:part.samples*2])


class CodexVoice(LiveVoice):
    STARTUP_TIMEOUT = 30

    def start(self, context, instructions, *, speaking_voice='', desktop=None, tools=(), wake_audio=None):
        self.stop('replaced')
        rate = self._rate(wake_audio)
        guide = instructions + ('\nUse client delegation for every journal operation, including requests to '
                                'remember something. Confirm a change only after the journal reports success. '
                                'Desktop actions and screen sharing are unavailable in this voice session.')
        # V3 bounds initial history to 8192 estimated tokens. Keep the newest
        # complete role-bearing messages and always retain Des's instructions.
        items = []
        budget = max(0, 29000 - len(guide.encode()))
        for message in reversed(context[-64:]):
            if message['role'] not in ('user','assistant') or not message['text']:
                continue
            size = len(message['text'].encode())
            if size > budget:
                break
            items.append(dict(role=message['role'], text=message['text']))
            budget -= size
        items.reverse()
        items.append(dict(role='developer', text=guide))
        self.quiet_bytes = 0
        self._launch(dict(items=items, voice=speaking_voice), None, desktop, tools, wake_audio, rate)

    def _buffer_capture(self, session, chunk):
        # Capture and RTP consume the same queue, including speech recorded
        # during setup. PipeWire and the peer have independent audio clocks.
        # Keep at least 400 ms of each quiet interval as a turn boundary.
        # When the sender is behind, further digital silence need not sit
        # behind it. Non-silent audio, including quiet speech, stays queued.
        if not any(chunk):
            remaining = max(0, session.rate * 2 * 400 // 1000 - self.quiet_bytes)
            self.quiet_bytes += len(chunk)
            if len(session.startup_pcm) >= session.rate // 10:  # 50 ms of mono s16
                chunk = chunk[:remaining]
        else:
            self.quiet_bytes = 0
        if len(session.startup_pcm) + len(chunk) > self.STARTUP_TIMEOUT * session.rate * 2:
            raise ValueError('Microphone buffer full.')
        session.startup_pcm.extend(chunk)

    def _ready(self, session):
        if session.audio_started and session.provider_ready and not session.ready:
            session.ready = True
            session.started.set()
        self._event(session)

    def mute(self, muted):
        session = self.session
        with session.lock:
            super().mute(muted)
            if muted:
                self.completed_turn = None
                session.desktop_call_id = ''

    def _request_close(self, session):
        self._finish(session)

    def _network(self, session, unused):
        try:
            asyncio.run(self._run(session))
        except ImportError:
            self._stop(session, 'dependency_missing', 'Codex voice requires python3-aiortc and python3-av.')
        except VoiceError as error:
            self._stop(session, 'codex_error', str(error))
        except Exception:
            self._stop(session, 'connection_error', 'Codex voice disconnected. Check your connection and try Talk again.')
        finally:
            self._finish(session)

    async def _run(self, session):
        from aiortc import AudioStreamTrack, RTCConfiguration, RTCPeerConnection, RTCSessionDescription
        from av import AudioFrame, AudioResampler

        loop = asyncio.get_running_loop()
        peer = RTCPeerConnection(RTCConfiguration(iceServers=[]))
        channel = peer.createDataChannel('oai-events')
        rate = session.rate
        size = rate // 50
        microphone = MicrophoneReader(rate)
        jobs = set()
        self.loop, self.channel = loop, channel
        self.completed_turn = None

        class Microphone(AudioStreamTrack):
            tick = 0
            deadline = None

            async def recv(track):
                now = loop.time()
                if track.deadline is not None:
                    await asyncio.sleep(max(0, track.deadline - now))
                track.deadline = max(track.deadline or now, loop.time() - .02) + .02
                with session.lock:
                    data = b''
                    if session.ready and not (session.closing or session.muted):
                        if session.wake_audio:
                            # The local detector already collected the complete
                            # utterance. Use the same catch-up path as early Talk.
                            session.startup_pcm.extend(session.wake_audio)
                            session.wake_audio = b''
                        data = microphone.read(session.startup_pcm)
                        if session.replaying:
                            session.speech_at = self.clock()
                            if not session.startup_pcm:
                                session.replaying = False
                                session.last_activity = self.clock()
                                session.audio.mute(False)
                                self._event(session)
                    frame = AudioFrame(format='s16', layout='mono', samples=size)
                    frame.planes[0].update(bytes(data).ljust(size*2, b'\0'))
                frame.sample_rate, frame.pts, frame.time_base = rate, track.tick, Fraction(1, rate)
                track.tick += size
                return frame

        peer.addTrack(Microphone())

        async def play(track):
            converter = AudioResampler(format='s16', layout='mono', rate=rate)
            while True:
                frame = await track.recv()
                for mono in converter.resample(frame):
                    if session.ready and not session.closing:
                        pcm = bytes(mono.planes[0])[:mono.samples*2]
                        await asyncio.to_thread(session.audio.play, pcm)
                        samples = memoryview(pcm).cast('h')
                        if any(abs(sample) > 350 for sample in samples[::4]):
                            with session.lock:
                                session.playback_until = self.clock() + .20
                                session.heard_output = True
                                if not session.speaking:
                                    session.speaking = True
                                    self._event(session)
                                self._level(session, samples, 'output')

        @peer.on('track')
        def on_track(track):
            if track.kind == 'audio':
                jobs.add(asyncio.create_task(play(track)))

        @channel.on('message')
        def on_message(raw):
            if session.closing or not isinstance(raw, str) or len(raw) > 64000:
                return
            try:
                event = json.loads(raw)
                kind = event.get('type')
                if kind == 'session.started' and not session.provider_ready:
                    self._receive(session, {'type':'session.started'})
                elif kind in ('input_transcript.added', 'output_transcript.added'):
                    if kind == 'input_transcript.added':
                        self.completed_turn = None
                    role = 'input' if kind.startswith('input') else 'output'
                    self._receive(session, {'type':f'session.{role}_transcript.delta',
                                            'delta':event['item']['text']})
                elif kind == 'turn.done' and event['turn'].get('role') == 'user':
                    turn = event['turn']
                    words = turn.get('transcript', '').strip()
                    heard = bool(words) and len(words) <= 8000 and not session.muted and self.clock()-session.speech_at <= 30
                    self.completed_turn = turn.get('id'), words, heard
                elif kind == 'delegation.created':
                    self._delegate(session, event['item'], jobs)
                elif kind in ('error', 'session.closed'):
                    self._stop(session, 'provider_closed', 'The Codex voice session ended.')
            except (KeyError, TypeError, ValueError):
                self._stop(session, 'protocol_error', 'Codex returned an unsupported voice event.')

        async def connect():
            await peer.setLocalDescription(await peer.createOffer())
            answer = await negotiate(peer.localDescription.sdp, session.config['items'], session.config['voice'])
            if not session.closing:
                await peer.setRemoteDescription(RTCSessionDescription(answer, 'answer'))

        connect_job = asyncio.create_task(connect())
        try:
            while not session.closing:
                if connect_job.done():
                    connect_job.result()
                for job in tuple(jobs):
                    if job.done():
                        jobs.remove(job)
                        job.result()
                if peer.connectionState in ('failed', 'closed') or channel.readyState == 'closed':
                    raise VoiceError('The Codex voice connection closed. Start Talk again to reconnect.')
                await asyncio.sleep(.05)
        finally:
            for job in (connect_job, *jobs):
                job.cancel()
            await asyncio.gather(connect_job, *jobs, return_exceptions=True)
            await peer.close()

    def _reply(self, call_id, text):
        if self.channel.readyState == 'open' and not self.session.closing:
            self.channel.send(json.dumps({'type':'delegation.context.append', 'delegation_item_id':call_id,
                                         'content':[{'type':'input_text', 'text':text[:14000]}]}))

    def desktop_result(self, call_id, summary, **unused):
        with self.session.lock:
            if self.session.desktop_call_id != call_id or self.session.closing:
                raise ValueError('Voice request ended.')
            self.session.desktop_call_id = ''
            self.loop.call_soon_threadsafe(self._reply, call_id, summary)

    def _delegate(self, session, item, jobs):
        call_id, turn_id = item['id'], item.get('user_bidi_turn_id')
        if not isinstance(call_id, str) or len(call_id) > 128:
            return
        with session.lock:
            if call_id in session.desktop_seen:
                return
            if len(session.desktop_seen) >= 4096:
                self._stop(session, 'session_limit', 'Start Talk again to continue.')
                return
            session.desktop_seen.add(call_id)
            if not session.desktop or session.desktop_call_id or session.muted or not turn_id:
                self._reply(call_id, 'This action is unavailable in this voice conversation.')
                return
            session.desktop_call_id = call_id

        async def dispatch():
            # Delegation can precede turn.done. Authorize from the actual audio
            # transcript for that turn, never from a model-generated task description.
            for _ in range(40):
                if session.muted or session.closing:
                    break
                if self.completed_turn and self.completed_turn[0] == turn_id:
                    _, words, heard = self.completed_turn
                    if heard and self.clock() - session.speech_at <= 30:
                        session.desktop({'name':'des_voice_journal', 'call_id':call_id, 'utterance':words})
                        return
                    break
                await asyncio.sleep(.05)
            if session.desktop_call_id == call_id and not session.closing:
                self.desktop_result(call_id, 'Ask Des again in a fresh voice request.')
        jobs.add(asyncio.create_task(dispatch()))

    def journal_current(self, call_id, words):
        session = self.session
        with session.lock:
            return (not session.closing and not session.muted and session.desktop_call_id == call_id
                    and self.completed_turn is not None and self.completed_turn[1:] == (words, True))
