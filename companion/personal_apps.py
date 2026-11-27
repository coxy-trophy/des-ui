"""Local email composition and calendar handoff for the signed-in desktop."""

import datetime as dt
from email.headerregistry import Address
from email.errors import HeaderParseError
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import sqlite3
import subprocess
import tempfile
import threading
from urllib.parse import quote, urlencode


ACTIONS = ('draft_email', 'add_event', 'calendar_draft')
FIELDS = {
    'action': {'type': 'string', 'enum': list(ACTIONS)},
    'recipients': {'type': ['array', 'null'], 'items': {'type': 'string'},
                   'description': 'Known recipient email addresses, or null for an unaddressed draft.'},
    'title': {'type': ['string', 'null'], 'description': 'Email subject or required event title.'},
    'body': {'type': ['string', 'null'], 'description': 'Email body or event details.'},
    'start': {'type': ['string', 'null'], 'description': 'For an event, ISO date or date and time, optionally with UTC offset. An unzoned time uses local wall time.'},
    'end': {'type': ['string', 'null'], 'description': 'Optional event end in the same form. For all-day events, the first date after the event.'},
    'location': {'type': ['string', 'null'], 'description': 'Optional event location.'},
}
TOOL = {
    'type': 'function', 'name': 'personal_apps', 'strict': True,
    'description': 'Prepare a draft in the default email composer, add an event to the DesOS desktop calendar, or prepare an event for import in a calendar app.',
    'parameters': {'type': 'object', 'additionalProperties': False, 'required': list(FIELDS), 'properties': FIELDS},
}
INSTRUCTIONS = ('Use personal_apps when the user asks to compose an email or create a calendar event. '
                'Resolve addresses from user-provided facts; leave an unknown recipient blank or ask. '
                'Use add_event for the local DesOS clock calendar and calendar_draft for a separately imported event. '
                'The user sends the email or imports the draft. Report the result the desktop returned. '
                'Use personal_agenda for reminders and personal tasks.')
CAL_HEADER = b'BEGIN:VCALENDAR\r\nVERSION:2.0\r\nPRODID:-//DesOS//Companion//EN\r\n'
CAL_END = b'END:VCALENDAR\r\n'
CAL_MAX_BYTES = 5 * 1024 * 1024   # Limit used by the shell calendar reader.


class PersonalAppError(ValueError):
    pass


def event_time(value):
    if not isinstance(value, str):
        raise PersonalAppError('Give a date or a date and time for the event.')
    try:
        if re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}', value):
            return dt.date.fromisoformat(value)
        if re.fullmatch(r'[0-9]{4}-[0-9]{2}-[0-9]{2}T[0-9]{2}:[0-9]{2}(?::[0-9]{2})?(?:Z|[+-][0-9]{2}:[0-9]{2})?', value):
            return dt.datetime.fromisoformat(value)
    except ValueError:
        pass
    raise PersonalAppError('Give a valid ISO date or date and time for the event.')


def call_arguments(call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 16000:
        raise PersonalAppError('The personal app request was invalid or too large.')
    item = json.loads(raw)
    if not isinstance(item, dict) or item.keys() != FIELDS.keys() or item['action'] not in ACTIONS:
        raise PersonalAppError('Choose a supported email or calendar action.')
    for key, maximum in (('title', 250), ('body', 5000), ('location', 500)):
        value = item[key]
        if value is None:
            continue
        if (not isinstance(value, str) or len(value) > maximum
                or any(not ch.isprintable() and not (key == 'body' and ch in '\n\r\t') for ch in value)):
            raise PersonalAppError('The draft contains invalid or oversized text.')
    if item['action'] == 'draft_email':
        if any(item[field] is not None for field in ('start', 'end', 'location')):
            raise PersonalAppError('Only addresses, subject and body belong in an email draft.')
        addresses = item['recipients']
        if addresses is not None:
            if not isinstance(addresses, list) or len(addresses) > 16:
                raise PersonalAppError('Give up to 16 email addresses.')
            for value in addresses:
                if (not isinstance(value, str) or not 1 <= len(value) <= 254 or not value.isascii()
                        or not value.isprintable() or value.strip() != value):
                    raise PersonalAppError('Use an email address for each recipient.')
                try:
                    address = Address(addr_spec=value)
                    if not address.username or not address.domain or address.addr_spec != value:
                        raise ValueError()
                except (ValueError, HeaderParseError, IndexError):
                    raise PersonalAppError('Use a plain email address for each recipient.') from None
    else:
        if item['recipients'] is not None or not (item['title'] or '').strip():
            raise PersonalAppError('Give a title for the local event.')
        start = event_time(item['start'])
        if item['end'] is not None:
            end = event_time(item['end'])
            if (type(start) is not type(end) or (isinstance(start, dt.datetime)
                    and (start.tzinfo is None) != (end.tzinfo is None)) or end <= start):
                raise PersonalAppError('Use an end after the start with matching date and time formats.')
    return item


def mailto(item):
    to = ','.join(quote(address, safe='@') for address in item['recipients'] or [])
    fields = {}
    if item['title'] is not None:
        fields['subject'] = item['title']
    if item['body'] is not None:
        fields['body'] = item['body'].replace('\r\n', '\n').replace('\r', '\n').replace('\n', '\r\n')
    return 'mailto:' + to + ('?' + urlencode(fields, quote_via=quote) if fields else '')


def calendar_text(value):
    text = value.replace('\r\n', '\n').replace('\r', '\n')
    return text.replace('\\', '\\\\').replace('\n', '\\n').replace(';', '\\;').replace(',', '\\,')


def calendar_when(name, when):
    if isinstance(when, dt.datetime):
        if when.tzinfo is not None:
            return name + when.astimezone(dt.timezone.utc).strftime(':%Y%m%dT%H%M%SZ')
        return name + when.strftime(':%Y%m%dT%H%M%S')
    return name + when.strftime(';VALUE=DATE:%Y%m%d')


def event_record(item, uid):
    lines = ['BEGIN:VEVENT', 'UID:' + uid, dt.datetime.now(dt.timezone.utc).strftime('DTSTAMP:%Y%m%dT%H%M%SZ'),
             calendar_when('DTSTART', event_time(item['start']))]
    if item['end'] is not None:
        lines.append(calendar_when('DTEND', event_time(item['end'])))
    for field, name in (('title', 'SUMMARY'), ('body', 'DESCRIPTION'), ('location', 'LOCATION')):
        if item[field]:
            lines.append(name + ':' + calendar_text(item[field]))
    lines.append('END:VEVENT')
    record = bytearray()
    for line in lines:
        length = 0
        for char in line:
            encoded = char.encode('utf-8')
            if length + len(encoded) > 75:
                record.extend(b'\r\n ')
                length = 1
            record.extend(encoded)
            length += len(encoded)
        record.extend(b'\r\n')
    return bytes(record)


class PersonalApps:
    def __init__(self, state_dir):
        self.root = Path(state_dir) / 'personal-apps'

    def dispatch(self, item, request_id, cancel):
        if cancel.is_set() or not request_id:
            raise PersonalAppError('The personal app request is no longer active.')
        digest = hashlib.sha256(json.dumps([request_id, item], sort_keys=True).encode()).hexdigest()
        self.root.mkdir(mode=0o700, exist_ok=True)
        if self.root.is_symlink() or self.root.stat().st_mode & 0o077:
            raise PersonalAppError('Personal app drafts need private Companion storage.')
        journal = self.root / 'handoffs.sqlite3'
        db = sqlite3.connect(journal, timeout=4)
        try:
            db.execute('CREATE TABLE IF NOT EXISTS handoffs (id TEXT PRIMARY KEY, result TEXT NOT NULL)')
            db.execute('BEGIN IMMEDIATE')
            previous = db.execute('SELECT result FROM handoffs WHERE id=?', (digest,)).fetchone()
            if previous:
                return previous[0]
            if cancel.is_set():
                raise PersonalAppError('The personal app request was cancelled.')
            action = item['action']
            if action != 'draft_email':
                path = self.save_event(item, digest)
            if action == 'add_event':
                result = f'Saved {item["title"]} to the local DesOS clock calendar.'
                db.execute('INSERT INTO handoffs VALUES(?,?)', (digest, result))
                db.commit()
                return result

            # Reserve the launch before starting a handler. After a crash a
            # repeat request can see the pending handoff without opening it twice.
            pending = 'An earlier app handoff is recorded. Check the desktop to see whether it opened.'
            db.execute('INSERT INTO handoffs VALUES(?,?)', (digest, pending))
            db.commit()
            if action == 'draft_email':
                launcher = ['gio', 'open'] if shutil.which('gio') else ['xdg-email']
                argv = [*launcher, mailto(item)]
                label = 'the email draft'
            else:
                argv, label = ['xdg-open', str(path)], f'the event draft at {path}'
            if cancel.is_set():
                result = f'Opening {label} was cancelled.'
            else:
                result = open_desktop_handler(argv, label)
            db.execute('UPDATE handoffs SET result=? WHERE id=?', (result, digest))
            db.commit()
            return result
        finally:
            db.close()

    def save_event(self, item, digest):
        private = item['action'] == 'calendar_draft'
        if private:
            folder, name = self.root, digest + '.ics'
        else:
            config = Path(os.environ.get('XDG_CONFIG_HOME') or Path.home() / '.config')
            folder, name = config / 'des-ui' / 'calendars', 'des-companion.ics'
        folder.mkdir(mode=0o700, parents=True, exist_ok=True)
        path = folder / name
        if path.is_symlink() or (path.exists() and not path.is_file()):
            raise PersonalAppError('The Companion calendar path is already used by another item.')
        existing = CAL_HEADER + CAL_END
        if path.exists():
            with path.open('rb') as source:
                existing = source.read(CAL_MAX_BYTES + 1)
            if (len(existing) > CAL_MAX_BYTES or not existing.startswith(CAL_HEADER)
                    or not existing.endswith(CAL_END)):
                raise PersonalAppError('The existing calendar file cannot be extended safely.')
        elif not private and sum(p.suffix.lower() == '.ics' for p in folder.iterdir()) >= 64:
            raise PersonalAppError('The desktop calendar already has the maximum number of calendar files.')
        # The identifier is short enough to fit on one iCalendar content line.
        uid = digest[:48] + '@desos.local'
        if ('\r\nUID:' + uid + '\r\n').encode() in existing:
            return path
        content = existing[:-len(CAL_END)] + event_record(item, uid) + CAL_END
        if len(content) > CAL_MAX_BYTES:
            raise PersonalAppError('This calendar has reached the desktop reader’s size limit.')
        with tempfile.NamedTemporaryFile(dir=folder, delete=False) as temp:
            try:
                temp.write(content)
                temp.flush()
                os.fsync(temp.fileno())
                os.replace(temp.name, path)
                directory = os.open(folder, os.O_RDONLY | os.O_DIRECTORY)
                try:
                    os.fsync(directory)
                finally:
                    os.close(directory)
            finally:
                Path(temp.name).unlink(missing_ok=True)
        return path


def open_desktop_handler(argv, label):
    environment = {key: value for key, value in os.environ.items()
                   if key not in ('OPENAI_API_KEY', 'ANTHROPIC_API_KEY')}
    try:
        proc = subprocess.Popen(argv, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                stderr=subprocess.DEVNULL, start_new_session=True, env=environment)
    except OSError:
        return f'The desktop could not launch a handler for {label}.'
    try:
        if proc.wait(timeout=1) != 0:
            return f'The desktop handler could not open {label}.'
    except subprocess.TimeoutExpired:
        threading.Thread(target=proc.wait, daemon=True).start()
        return f'Requested opening {label}. The desktop handler has not confirmed opening it.'
    return f'The desktop handler accepted the request to open {label} for review.'
