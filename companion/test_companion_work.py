"""End-to-end Companion job, scheduling and conversation regressions."""
import datetime
import json
import shutil
import tempfile
import time
import unittest
from pathlib import Path

import agenda
import recall
import workspace
from service import Service, Store, tool_summary
from terminal_sessions import TOOL
from test_voice import Audio, Socket
from voice import LiveVoice


def agenda_request(action, **fields):
    args = {**dict.fromkeys(agenda.FIELDS), 'action':action, **fields}
    return agenda.call_arguments({'arguments':json.dumps(args)})


class WorkTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)

    def test_scheduling_survives_restart_handles_a_missed_weekend_and_deduplicates(self):
        monday = datetime.datetime(2026, 11, 30, 10, 0)
        now = [monday.timestamp()]
        store = Store(self.root)
        task = agenda_request('add', title='Review design', due='2026-11-30T10:05', repeat='weekdays')
        book = agenda.Agenda(store.db, lambda:now[0])
        result = book.dispatch(task, 'one')
        self.assertEqual(book.dispatch(task, 'one'), result)
        once = agenda_request('add', title='Call back', minutes=1)
        book.dispatch(once, 'two')
        store.close()
        store = Store(self.root)
        self.addCleanup(store.close)
        book = agenda.Agenda(store.db, lambda:now[0])
        now[0] = (monday + datetime.timedelta(days=6)).timestamp()
        messages = []
        book.deliver_due(messages.append)
        book.deliver_due(messages.append)
        self.assertEqual(messages, ['Reminder · Call back','Reminder · Review design'])
        self.assertIn('2026-12-07 10:05', book.dispatch(agenda_request('list'), None))
        book.dispatch(agenda_request('reschedule', item=1, minutes=30), 'move')
        self.assertIn('weekdays', book.dispatch(agenda_request('list'), None))
        book.dispatch(agenda_request('reschedule', item=1, minutes=30, repeat='once'), 'three')
        self.assertNotIn('weekdays', book.dispatch(agenda_request('list'), None))
        book.dispatch(agenda_request('cancel', item=1), 'four')
        self.assertFalse(book.has_timers())
        self.assertEqual(book.dispatch(agenda_request('list'), None), 'Your agenda is empty.')

    def test_routines_survive_restart_and_keep_newer_edits(self):
        store = Store(self.root)
        routines = workspace.Routines(store.db)
        def req(action, **fields):
            args = {'action':action, 'name':'Release', 'version':None, 'steps':None, **fields}
            return workspace.routine_arguments({'arguments':json.dumps(args)})
        routines.dispatch(req('save', steps=['Build the project', 'Report the result']))
        store.close()
        store = Store(self.root)
        self.addCleanup(store.close)
        routines = workspace.Routines(store.db)
        self.assertEqual(json.loads(routines.dispatch(req('get')))['version'], 1)
        routines.dispatch(req('save', steps=['Build the project', 'Run the tests'], version=1))
        with self.assertRaises(workspace.RoutineError):
            routines.dispatch(req('forget', version=1))
        self.assertEqual(routines.names(), ['Release'])
        routines.dispatch(req('forget', version=2))
        self.assertEqual(routines.names(), [])

    def test_memory_needs_the_current_fact_and_previous_value_to_change_it(self):
        store = Store(self.root)
        self.addCleanup(store.close)
        note = {'action':'remember','text':'I prefer short answers','id':None,'previous':None}
        with self.assertRaises(recall.NoteError):
            recall.change_note(store, note, 'Read the release notes.')
        for _ in range(2):
            recall.change_note(store, note, 'Des, please remember that I prefer short answers.')
        self.assertEqual(len(store.memories()), 1)
        correct = {'action':'correct','text':'Long answers','id':1,'previous':'I prefer short answers'}
        recall.change_note(store, correct, 'Long answers are better. Save that instead.')
        with self.assertRaises(recall.NoteError):
            recall.change_note(store, {**correct,'action':'forget','text':None}, 'Forget that.')
        self.assertIn('Long answers', store.memories()[0]['text'])

    def test_replaying_a_settings_stop_cannot_interrupt_the_next_command(self):
        store = Store(self.root)
        service = Service(store, lambda event: None, environment_key='fixture')
        self.addCleanup(service.close)
        with service.terminals.db() as db:
            db.execute("INSERT INTO sessions(id,folder,topic,touched) VALUES('one',?,'tests',0)", (str(self.root),))
            for operation in ('old','current'):
                db.execute("INSERT INTO commands(session,request,operation,argv,state,created) "
                           "VALUES('one','user',?,'[1]','running',0)", (operation,))
        selected = service.terminals.active_commands()
        old, current = sorted(row['id'] for row in selected)
        service.command({'type':'stop_terminal_command','command':old})
        service.command({'type':'stop_terminal_command','command':old})
        states = {row['id']:row['state'] for row in service.terminals.active_commands()}
        self.assertEqual(states, {old:'stopping', current:'running'})

    def test_agenda_can_retrieve_the_middle_of_a_full_list(self):
        store = Store(self.root)
        self.addCleanup(store.close)
        book = agenda.Agenda(store.db)
        for i in range(30):
            book.dispatch(agenda_request('add', title=f'Task {i}'), str(i))
        page = book.dispatch(agenda_request('list'), None)
        self.assertIn('List again with item 12', page)
        self.assertIn('#13 Task 12', book.dispatch(agenda_request('list', item=12), None))

    def test_large_result_fits_both_transport_and_chat_and_keeps_last_outcome(self):
        text = tool_summary('Output ' * 1400 + 'Did not open the app.')
        self.assertLessEqual(len(text), 3600)
        self.assertIn('omitted', text)
        self.assertTrue(text.endswith('Did not open the app.'))

    @unittest.skipUnless(shutil.which('tmux'), 'real terminal sessions require tmux')
    def test_voice_conversation_while_two_real_jobs_run_targeted_stop_and_idle_announcement(self):
        events, devices = [], []
        socket = Socket()
        now = [100.]
        def voice(emit, transcript):
            def audio(capture, fail, **options):
                devices.append(Audio(capture, fail))
                return devices[-1]
            return LiveVoice(emit, transcript, connect=lambda key:socket, audio_factory=audio, clock=lambda:now[0])
        service = Service(Store(self.root/'state'), events.append, environment_key='fake',
                          voice_factory=voice, clock=lambda:now[0])
        self.addCleanup(service.terminals.tmux, 'kill-server', check=False)
        self.addCleanup(service.close)
        service.command({'type':'configure','enabled':True,'desktop_enabled':True})
        service.command({'type':'voice_start','id':7})
        socket.event('session.started')
        accepted = set()

        def until(condition):
            end = time.monotonic()+9
            while time.monotonic() < end:
                service.pump()
                for event in events:
                    if event['type'] == 'project_request' and event['task'] not in accepted:
                        accepted.add(event['task'])
                        service.command({'type':'project_authorized','task':event['task'],'allowed':True})
                if condition():
                    return
                time.sleep(.015)
            self.fail('Timed out waiting for the simulated voice and real background jobs.')

        def say(words):
            devices[0].capture(b'\x10\x10'*240)
            socket.event('session.input_transcript.delta', delta=words)
        def invoke(name, args, cid):
            socket.event('response.event', event={'type':'response.output_item.done',
                         'item':{'type':'function_call','name':name,'arguments':json.dumps(args),'call_id':cid}})
            until(lambda:any(e.get('item',{}).get('call_id') == cid for e in socket.sent))
            return next(e['item']['output'] for e in socket.sent if e.get('item',{}).get('call_id') == cid)
        until(lambda: service.voice.session.ready)
        say('Run my build and check the release notes while we talk.')
        def job(topic, argv):
            return dict(action='run', topic=topic, folder=str(self.root), argv=argv, agent=None, text=None)
        wait_for_file = ['python3','-c',
                         'import time; from pathlib import Path\nwhile not Path("finish").exists(): time.sleep(.05)']
        output = invoke('start_background_jobs', {'jobs':[job('build', ['/usr/bin/sleep','60']),
                                                          job('release notes', wait_for_file)]}, 'pair')
        self.assertIn('Queued build', output)
        self.assertIn('Queued release notes', output)
        until(lambda:all(x['state']=='running' for x in service.terminals.describe()))
        socket.event('session.output_transcript.delta', delta='Both have started.')
        say('What did you think of the blue design?')
        socket.event('session.output_transcript.delta', delta='I liked how easy it was to read.')
        until(lambda:'easy it was to read' in service.store.messages()[-1]['text'])
        self.assertEqual({x['state'] for x in service.terminals.describe()}, {'running'})
        say('Leave the release notes going, just stop the build.')
        stop = {**dict.fromkeys(TOOL['parameters']['required']), 'action':'stop','topic':'build'}
        self.assertIn('Requested a stop for build', invoke(TOOL['name'], stop, 'stop-one'))
        self.assertEqual(next(j['state'] for j in service.terminals.describe() if j['topic']=='release notes'), 'running')
        socket.event('session.output_transcript.delta', delta='I requested a stop for the build.')
        (self.root/'finish').touch()
        until(lambda:any(j['topic']=='release notes' and j['state']=='finished' for j in service.terminals.describe()))
        # Notices arriving mid-conversation wait. No synthetic user speech or permission grant.
        def spoken():
            return [e['item']['content'][0]['text'] for e in socket.sent
                    if e.get('type') == 'response.item.create' and e['item'].get('role')=='developer']
        for _ in range(4):
            now[0] += 6
            service.pump()
            time.sleep(.05)
        until(lambda:any('release notes' in update for update in spoken()))
        self.assertTrue(service.voice_active)
        self.assertEqual(len(accepted),2)
        denied = invoke(TOOL['name'], stop, 'from-announcement')
        self.assertIn('unavailable', denied)
        self.assertEqual(len(accepted),2)
