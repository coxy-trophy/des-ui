"""User-owned tasks and calendar reminders in the private Companion database."""
import datetime as dt
import json
import time

ACTIONS = ('list', 'add', 'reschedule', 'complete', 'cancel')
REPEATS = ('once', 'daily', 'weekdays', 'weekly')
FIELDS = ('action', 'title', 'due', 'minutes', 'repeat', 'item')
TOOL = {
    'type': 'function', 'name': 'personal_agenda', 'strict': True,
    'description': (
        'Keep personal tasks and deliver requested reminders locally, including after the conversation ends. '
        'List to discover item numbers. Set item to the last number of a list page to continue. Add a task with an optional due time. For relative delays use minutes, '
        'for local wall-clock times use due as YYYY-MM-DDTHH:MM. Choose daily, weekdays or weekly to repeat. Rescheduling preserves recurrence unless repeat is once or a new interval. '
        'For complete, cancel or reschedule use the item number from the list. Unused fields are null. '
        'The reminder delivers a notification and can be spoken during an active conversation.'
    ),
    'parameters': {'type': 'object', 'additionalProperties': False, 'required': list(FIELDS),
                   'properties': {'action': {'type': 'string', 'enum': list(ACTIONS)},
                                  'title': {'type': ['string', 'null']},
                                  'due': {'type': ['string', 'null']},
                                  'minutes': {'type': ['integer', 'null']},
                                  'repeat': {'type': ['string', 'null'], 'enum': [*REPEATS, None]},
                                  'item': {'type': ['integer', 'null']}}},
}
INSTRUCTIONS = ('Use personal_agenda for the user’s commitments, calendar reminders and recurring check-ins. '
                'Use the local clock, resolve references from the list, and clarify ambiguous dates. '
                'A reminder is delivered as a message. Creating one does not schedule a command.')


class AgendaError(ValueError):
    pass


def call_arguments(call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 2400:
        raise AgendaError('Invalid agenda request.')
    args = json.loads(raw)
    if not isinstance(args, dict) or set(args) != set(FIELDS) or args['action'] not in ACTIONS:
        raise AgendaError('Invalid agenda action.')
    action = args['action']
    needed = {'list': set(), 'complete': {'item'}, 'cancel': {'item'}, 'add': {'title'},
              'reschedule': {'item'}}[action]
    present = {k for k in FIELDS[1:] if args[k] is not None}
    allowed = needed | ({'item'} if action == 'list' else set()) | ({'due', 'minutes', 'repeat'} if action in ('add', 'reschedule') else set())
    if not needed <= present <= allowed:
        raise AgendaError('Unexpected or missing agenda fields.')
    if 'item' in present and (type(args['item']) is not int or not 1 <= args['item'] < 2**63):
        raise AgendaError('Select an item from the agenda.')
    if 'title' in present:
        title = args['title']
        if not isinstance(title, str) or not 1 <= len(title.strip()) <= 200 or not title.isprintable():
            raise AgendaError('Choose a short, single-line task description.')
        args['title'] = title.strip()
    if 'due' in present:
        wall_time(args['due'])
    if 'minutes' in present and (type(args['minutes']) is not int or not 1 <= args['minutes'] <= 5256000):
        raise AgendaError('Choose a delay between one minute and ten years.')
    if ('minutes' in present and 'due' in present
            or 'repeat' in present and args['repeat'] not in REPEATS
            or ('repeat' in present or action == 'reschedule') and not {'due', 'minutes'} & present):
        raise AgendaError('Choose one time for the reminder.')
    return args


def wall_time(value):
    try:
        if isinstance(value, str) and len(value) == 16:
            result = dt.datetime.strptime(value, '%Y-%m-%dT%H:%M')
            if result.isoformat(timespec='minutes') == value and 1970 <= result.year <= 2100:
                return result
    except ValueError:
        pass
    raise AgendaError('Use a local date and time to the minute.')


def next_due(due, repeat, now):
    previous = dt.datetime.fromtimestamp(due)
    today = dt.datetime.fromtimestamp(now).date()
    step = 7 if repeat == 'weekly' else 1
    days = max(step, ((today - previous.date()).days // step) * step)
    candidate = previous + dt.timedelta(days=days)
    while candidate.timestamp() <= now or repeat == 'weekdays' and candidate.weekday() >= 5:
        candidate += dt.timedelta(days=step)
    return candidate.timestamp()


def describe(row):
    item, title, due, repeat = row
    parts = [f'#{item} {title}']
    if due is not None:
        parts.append(dt.datetime.fromtimestamp(due).strftime('%Y-%m-%d %H:%M'))
    if repeat:
        parts.append(repeat)
    return ' · '.join(parts)


class Agenda:
    def __init__(self, db, clock=time.time):
        self.db, self.clock = db, clock
        self.db.executescript("""
            CREATE TABLE IF NOT EXISTS agenda(
                id INTEGER PRIMARY KEY AUTOINCREMENT, title TEXT NOT NULL, due REAL, repeat TEXT);
            CREATE TABLE IF NOT EXISTS agenda_receipts(
                id INTEGER PRIMARY KEY, request TEXT NOT NULL, args TEXT NOT NULL, result TEXT NOT NULL,
                UNIQUE(request, args));
        """)

    def items(self):
        return [{'id':row[0], 'description':describe(row).split(' ', 1)[1]}
                for row in self.db.execute('SELECT id,title,due,repeat FROM agenda ORDER BY due IS NULL,due,id')]

    def has_timers(self):
        return bool(self.db.execute('SELECT 1 FROM agenda WHERE due IS NOT NULL LIMIT 1').fetchone())

    def dispatch(self, args, request_id):
        if args['action'] == 'list':
            rows = self.db.execute('SELECT id,title,due,repeat FROM agenda ORDER BY due IS NULL,due,id').fetchall()
            cursor = args.get('item')
            if cursor is not None:
                offset = next((i + 1 for i, row in enumerate(rows) if row[0] == cursor), None)
                if offset is None:
                    raise AgendaError('The agenda changed. List it again from the beginning.')
                rows = rows[offset:]
            page = rows[:12]
            result = [describe(row) for row in page]
            if len(rows) > len(page):
                result.append(f'More items follow. List again with item {page[-1][0]}.')
            return '\n'.join(result) or ('End of the agenda.' if cursor else 'Your agenda is empty.')
        if not request_id:
            raise AgendaError('Ask Des directly to change your agenda.')
        encoded = json.dumps(args, sort_keys=True)
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            previous = self.db.execute('SELECT result FROM agenda_receipts WHERE request=? AND args=?',
                                       (request_id, encoded)).fetchone()
            if previous:
                return previous[0]
            result = self._change(args)
            self.db.execute('INSERT INTO agenda_receipts(request,args,result) VALUES(?,?,?)',
                            (request_id, encoded, result))
            self.db.execute('DELETE FROM agenda_receipts WHERE id <= (SELECT max(id)-128 FROM agenda_receipts)')
            return result

    def _change(self, args):
        action, item = args['action'], args['item']
        row = None
        if item is not None:
            row = self.db.execute('SELECT id,title,due,repeat FROM agenda WHERE id=?', (item,)).fetchone()
            if not row:
                raise AgendaError('That item is no longer on your agenda. List the current items.')
        if action in ('complete', 'cancel'):
            self.db.execute('DELETE FROM agenda WHERE id=?', (item,))
            return ('Completed ' if action == 'complete' else 'Cancelled ') + describe(row)
        now = self.clock()
        due = None
        if args['minutes'] is not None:
            due = now + args['minutes'] * 60
        elif args['due'] is not None:
            local = wall_time(args['due'])
            due = local.timestamp()
            if dt.datetime.fromtimestamp(due) != local:
                raise AgendaError('That local time does not occur because the clocks change.')
        if due is not None and due <= now:
            raise AgendaError('Choose a reminder time in the future.')
        repeat = args['repeat'] if args['repeat'] is not None or row is None else row[3]
        if repeat == 'once':
            repeat = None
        if repeat == 'weekdays' and dt.datetime.fromtimestamp(due).weekday() >= 5:
            due = next_due(due, repeat, due)
        if action == 'reschedule':
            self.db.execute('UPDATE agenda SET due=?,repeat=? WHERE id=?', (due, repeat, item))
            title = row[1]
        else:
            if self.db.execute('SELECT count(*) FROM agenda').fetchone()[0] >= 48:
                raise AgendaError('Your agenda is full. Complete or cancel existing items first.')
            title = args['title']
            item = self.db.execute('INSERT INTO agenda(title,due,repeat) VALUES(?,?,?)',
                                   (title, due, repeat)).lastrowid
        return 'Saved ' + describe((item, title, due, repeat))

    def deliver_due(self, deliver):
        now = self.clock()
        if not self.db.execute('SELECT 1 FROM agenda WHERE due<=? LIMIT 1', (now,)).fetchone():
            return False
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            rows = self.db.execute('SELECT id,title,due,repeat FROM agenda WHERE due<=? ORDER BY due,id LIMIT 4',
                                   (now,)).fetchall()
            for item, title, due, repeat in rows:
                deliver('Reminder · ' + title)
                if repeat:
                    self.db.execute('UPDATE agenda SET due=? WHERE id=?', (next_due(due, repeat, now), item))
                else:
                    self.db.execute('DELETE FROM agenda WHERE id=?', (item,))
        return bool(rows)
