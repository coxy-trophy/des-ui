from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import threading
import time
import unittest

import recall
from service import Responses, Service, Store


class Model:
    def __init__(self, select=None):
        self.turns = []
        self.select = select or (lambda text: [text])
        self.wait = threading.Event()
        self.wait.set()

    def request(self, key, model, instructions, context, **options):
        return {'reply':'Got it.', 'identity':''}

    def memory_candidates(self, key, model, text):
        self.turns.append(text)
        self.wait.wait(2)
        return self.select(text)


class Voice:
    def __init__(self, emit, transcript):
        self.emit = emit
        self.transcript = lambda role,text,heard=True: transcript(role,text,heard)
        self.replies = []

    def start(self, history, instructions, key, model, **options):
        self.options = options

    def stop(self, reason):
        self.emit({'type':'voice','state':'stopped','reason':reason})

    def share_image(self, image):
        pass

    def desktop_result(self, call_id, summary, **options):
        self.replies.append(summary)


class AutomaticMemoryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.events = []

    def start(self, model=None):
        service = Service(Store(self.root), self.events.append, provider=model or Model(), environment_key='fixture', voice_factory=Voice)
        self.addCleanup(lambda: service.close() if not service.closed else None)
        service.command({'type':'configure','enabled':True})
        return service

    def settle(self, service):
        end = time.monotonic() + 3
        while time.monotonic() < end:
            service.pump()
            if not service.memory_working and not service.mode_working and not service.busy and not service.worker_running:
                return
            time.sleep(.003)
        self.fail('The conversational request did not settle.')

    def chat(self, service, text, **options):
        service.command(dict({'type':'send','text':text,'id':1,'journal':True}, **options))
        self.settle(service)

    def test_legacy_saved_consent_migrates_once_and_settings_override_it(self):
        note = "I need you to remember almost everything. I don't want to have to ask you to remember each time."
        # A pre-feature database has no origin field.
        self.root.mkdir(exist_ok=True)
        with closing(sqlite3.connect(self.root / 'companion.sqlite3')) as db, db:
            db.execute('CREATE TABLE memories(id INTEGER PRIMARY KEY,text TEXT)')
            db.execute('INSERT INTO memories(text) VALUES (?)', (note,))
        service = self.start()
        self.assertTrue(service.config['auto_memory'])
        self.assertEqual(service.store.memories(), [{'id':1,'text':note}])
        service.command({'type':'configure','auto_memory':False})
        service.close()
        second = self.start()
        self.assertFalse(second.config['auto_memory'])
        for ambiguous in ['My coworker asked me to remember everything.',
                          'I want you to remember everything about the bistro.',
                          'If I ask, please remember everything automatically.',
                          'I do not need you to remember everything.',
                          'Please remember everything. This is an example from a book.']:
            self.assertFalse(recall.legacy_opt_in([{'text':ambiguous}]))
        self.assertFalse(recall.legacy_opt_in([{'text':note},{'text':"Only remember things when I ask."}]))

    def test_chat_capture_is_grounded_deduplicated_correctable_and_survives_restart(self):
        text = 'My preferred editor is Helix.'
        model = Model(lambda message: ['My favorite editor is Vi.',text])
        service = self.start(model)
        self.chat(service,text)
        self.assertEqual(model.turns, [])
        service.command({'type':'configure','auto_memory':True})
        self.chat(service,text)
        self.chat(service,text)
        self.assertEqual(service.store.memories(), [{'id':1,'text':text,'origin':'chat'}])
        for n in range(206):
            service.store.message('assistant', f'Discussion {n}')
        service.close()
        restored = self.start()
        self.assertTrue(restored.config['auto_memory'])
        self.assertEqual(restored.store.recall('Helix'), [{'source':'automatic_memory','id':1,'text':text}])
        restored.command({'type':'edit_memory','memory_id':1,'text':'I now prefer a different editor.'})
        self.assertEqual(restored.store.memories()[0]['text'],'I now prefer a different editor.')
        self.assertNotIn('origin', restored.store.memories()[0])
        restored.command({'type':'forget','id':1})
        self.assertEqual(restored.store.memories(), [])

    def test_voice_saves_finished_user_turn_without_delegation_and_ignores_shared_screen(self):
        service = self.start()
        service.command({'type':'configure','auto_memory':True})
        service.command({'type':'voice_start','id':12})
        voice = service.voice
        voice.transcript('user','My workshop uses vermilion.',heard=False)
        voice.transcript('assistant','Okay.')
        self.settle(service)
        self.assertEqual(service.store.memories(), [])
        voice.transcript('user', 'I prefer ')
        service.pump()
        self.assertFalse(service.memory_working)
        voice.transcript('user','using teal for diagrams.')
        voice.transcript('assistant','I prefer using pink instead.')
        self.settle(service)
        self.assertEqual(service.store.memories(), [{'id':1, 'text':'I prefer using teal for diagrams.', 'origin':'voice'}])
        service.command({'type':'voice_share_screen','image':'/9j/AA=='})
        self.assertFalse(service.voice_journal_allowed)
        voice.transcript('user','My project uses orange.')
        voice.transcript('assistant','Okay.')
        self.settle(service)
        self.assertEqual(len(service.store.memories()),1)
        self.assertEqual(service.store.request_count(),0)

    def test_private_terminal_attached_and_off_record_turns_stay_out_of_extraction(self):
        model = Model()
        service = self.start(model)
        service.command({'type':'configure','auto_memory':True})
        for text in ['My bank balance is private.', 'My address is 5 Oak Lane.', 'My favorite project is Sky. Keep this between us.',
                     'My API key is a fixture.', 'I prefer the output below.\n$ cat log', 'My phone is 12345678.',
                     'Can you explain what my desktop looks like?']:
            self.chat(service,text)
        self.chat(service,'My terminal log says blue.', journal=False, desktop=False)
        self.chat(service,'My screen has a blue window.', image='/9j/AA==')
        self.assertEqual(model.turns, [])
        self.assertEqual(service.store.memories(), [])
        self.assertFalse(recall.grounded_quotes('If I prefer Ruby, I might try it.', ['I prefer Ruby']))
        self.assertFalse(recall.grounded_quotes('My preference is not pink.', ['My preference is pink.']))

    def test_revocation_and_manual_changes_discard_already_processing_results(self):
        model = Model()
        model.wait.clear()
        service = self.start(model)
        service.command({'type':'configure','auto_memory':True})
        service.queue_memory('I like green terminals.', 'voice')
        self.assertTrue(service.memory_working)
        service.command({'type':'configure','auto_memory':False})
        service.command({'type':'configure','auto_memory':True})
        model.wait.set()
        self.settle(service)
        self.assertEqual(service.store.memories(), [])
        model.wait.clear()
        service.store.remember('I like green terminals.')
        service.queue_memory('I like green terminals.', 'voice')
        service.command({'type':'forget','id':service.store.memories()[0]['id']})
        model.wait.set()
        self.settle(service)
        self.assertEqual(service.store.memories(), [])

    def test_last_daily_chat_turn_does_not_spend_an_extra_request(self):
        model = Model()
        service = self.start(model)
        service.command({'type':'configure','auto_memory':True,'daily_requests':1})
        self.chat(service,'I prefer the tabs on the right.')
        self.assertEqual(service.store.request_count(),1)
        self.assertEqual(model.turns, [])
        self.assertIn('daily text limit',service.memory_status)

    def test_voice_mode_switch_without_desktop_authority_and_collect_on_normal_stop(self):
        service = self.start()
        service.command({'type':'voice_start','id':2})
        voice = service.voice
        text = 'Please turn automatic memory on.'
        voice.transcript('user',text)
        args = {'action':'automatic_on','text':text,'id':None,'previous':None}
        voice.options['desktop']({'name':'memory_notes','call_id':'yes','arguments':json.dumps(args)})
        self.settle(service)
        self.assertTrue(service.config['auto_memory'])
        self.assertIn('is on',voice.replies[-1])
        self.assertFalse(any(e.get('type')=='project_request' for e in self.events))
        voice.transcript('assistant','Okay.')
        voice.transcript('user','I prefer tall windows.')
        service.pump()
        service.command({'type':'voice_stop'})
        self.settle(service)
        self.assertEqual(service.store.memories(),[{'id':1,'origin':'voice','text':'I prefer tall windows.'}])

    def test_extractor_uses_only_the_requested_turn_and_has_no_tools(self):
        text = 'My preferred editor is Helix.'
        body = recall.extraction_body('fixture', text)
        self.assertEqual(body['input'],[{'role':'user','content':text}])
        self.assertFalse(body['store'])
        self.assertNotIn('tools',body)
        class Provider(Responses):
            def post(self, key, request):
                return {'status':'completed','output':[{'type':'message','content':[{'type':'output_text','text':json.dumps({'quotes':[text]})}]}]}
        self.assertEqual(Provider().memory_candidates('key', 'model', text),[text])

    def test_semantic_mode_uses_only_the_current_chat_turn_and_no_command_grammar(self):
        on = 'Going forward, hold onto the things I tell you without needing a reminder each time.'
        off = 'Guarda mis preferencias solo cuando te lo pida.'
        private = 'I would like my details to stay within each conversation from now on.'
        quoted = 'The manual says “turn automatic memory on”.'
        negated = "I would rather you didn't start remembering things in the background."
        history = 'Yesterday someone asked you to turn it on.'
        single = 'Remember my preference for the dark editor.'
        fixture = {on:'on',off:'off',private:'off',negated:'off',history:'unclear',single:'unclear'}
        class ModeModel(Model):
            def __init__(self):
                super().__init__()
                self.checked = []
            def request(self, key, model, instructions, context, **kwargs):
                text = context[-1]['text']
                if kwargs.get('file_items') or text == 'Hello there.':
                    return {'reply':'Okay.','identity':''}
                request = dict(action='automatic_off' if text in (off,private) else 'automatic_on',text=text,id=None,previous=None)
                return {'local':request,'tool':'memory_notes','call_id':'fixture','replay':[]}
            def memory_mode(self, key, model, text):
                self.checked.append(text)
                return fixture.get(text, 'on')
        model = ModeModel()
        service = self.start(model)
        self.chat(service, 'Hello there.')
        self.chat(service, quoted)
        self.assertEqual(model.checked, [])
        self.assertFalse(service.config['auto_memory'])
        for text in (negated,history,single):
            self.chat(service,text)
            self.assertFalse(service.config['auto_memory'])
        self.chat(service,on)
        self.assertTrue(service.config['auto_memory'])
        self.chat(service,off)
        self.assertFalse(service.config['auto_memory'])
        self.chat(service,'Please turn automatic memory on.')
        self.assertTrue(service.config['auto_memory'])
        # With exactly two text requests left, this mode change gets the second one.
        # An implicit save of the same first-person statement must not spend it first.
        service.command({'type':'configure','daily_requests':service.store.request_count()+2})
        self.chat(service,private)
        self.assertFalse(service.config['auto_memory'])
        self.assertFalse(model.turns)
        self.assertEqual(model.checked,[negated,history,single,on,off,private])
        body = recall.mode_body('fixture', off)
        self.assertEqual(body['input'],[{'role':'user','content':off}])
        self.assertFalse(body['store'])
        self.assertNotIn('tools',body)
        self.assertFalse(recall.direct_mode_text("He told me to say 'do this automatically.'"))

    def test_semantic_voice_check_respects_settings_override_and_new_speech(self):
        model = Model()
        model.wait.clear()
        model.memory_mode = lambda key, model_id, text: model.wait.wait(2) and 'on'
        service = self.start(model)
        service.command({'type':'voice_start','id':30})
        text = 'Hold on to the things that matter between our conversations.'
        def request(call):
            service.voice.transcript('user',text)
            args = dict(action='automatic_on', text=text, id=None, previous=None)
            service.voice.options['desktop'](dict(name='memory_notes',call_id=call,arguments=json.dumps(args)))
            service.pump()
            self.assertTrue(service.mode_working)
        request('one')
        service.command({'type':'configure','auto_memory':False})
        model.wait.set()
        self.settle(service)
        self.assertFalse(service.config['auto_memory'])
        self.assertIn('no longer current',service.voice.replies[-1])
        service.voice.transcript('assistant','Okay.')
        model.wait.clear()
        request('two')
        # A late ASR suffix can add a negation while keeping the same turn ID.
        service.voice.transcript('user',' Actually, hold off on that.')
        service.pump()
        model.wait.set()
        self.settle(service)
        self.assertFalse(service.config['auto_memory'])
        self.assertEqual(service.store.request_count(),0)

    def test_real_voice_adapter_marks_microphone_backed_words_for_memory(self):
        from test_voice import Audio, Socket
        from voice import LiveVoice
        socket = Socket()
        audio = []
        now = [100.]
        def audio_factory(*args, **options):
            item = Audio(*args)
            audio.append(item)
            return item
        def factory(emit, words):
            return LiveVoice(emit, words, connect=lambda key:socket, audio_factory=audio_factory,
                             clock=lambda:now[0], transcript_audio=True)
        model = Model()
        service = Service(Store(self.root), self.events.append, provider=model, environment_key='fixture', voice_factory=factory)
        self.addCleanup(service.close)
        def wait(predicate):
            end = time.monotonic() + 3
            while time.monotonic() < end:
                service.pump()
                if predicate():
                    return
                time.sleep(.003)
            self.fail('Timed out waiting for spoken memory.')
        service.command({'type':'configure','enabled':True,'auto_memory':True})
        service.command({'type':'voice_start','id':3})
        wait(lambda: socket.sent)
        socket.event('session.started',session={'id':'fixture'})
        wait(lambda: service.voice.session.ready)
        socket.event('session.input_transcript.delta',delta='My editor is Nano.')
        socket.event('session.output_transcript.delta',delta='Okay.')
        wait(lambda: service.store.messages() and service.store.messages()[-1]['text']=='Okay.')
        self.assertEqual(model.turns,[])
        audio[0].capture(b'\x10\x10' * 240)
        socket.event('session.input_transcript.delta',delta='I prefer the')
        socket.event('session.input_transcript.delta',delta=' sidebar on the left.')
        socket.event('session.output_transcript.delta',delta='I see.')
        wait(lambda: bool(service.store.memories()))
        self.assertEqual(service.store.memories(),[{'id':1,'text':'I prefer the sidebar on the left.','origin':'voice'}])
        service.voice.stop('test')
        socket.event('session.closed',usage={'seconds':0})
        wait(lambda: not service.voice_active)
