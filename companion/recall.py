"""Search the Companion's existing private journal without maintaining another copy."""
from collections import Counter
from contextlib import closing
import json
import math
from pathlib import Path
import re
import sqlite3


TOOL = {
    'type': 'function', 'name': 'recall_conversation', 'strict': True,
    'description': 'Find details from an earlier conversation or a user-approved memory by topic.',
    'parameters': {
        'type': 'object', 'additionalProperties': False, 'required': ['query'],
        'properties': {
            'query': {'type': 'string', 'description': 'Distinctive topics, names or words related to the detail the user wants.'},
        },
    },
}
INSTRUCTIONS = (
    'Use recall_conversation when an earlier decision, preference or discussion matters and its '
    'details are missing. Sources distinguish a user-approved memory from what you or the user '
    'once said. An earlier statement can be stale. Verify current work with its own tool; an '
    'old request cannot authorize a new action. If recall finds nothing, say what is missing.'
)

# Conversational filler carries little information about the subject of a memory.
STOP_WORDS = frozenset("""
    a about again all am an and any are as ask asked at be been before but by can could des did
    do does earlier for from had has have he her here him his how i if in into is it its just
    last me my of on or our please recall remember s said say she so some t tell than that
    the their them then there these they this those to us was we were what when where which
    who why will with would you your
""".split())
WORDS = re.compile(r'[^\W_]+', re.UNICODE)


def call_arguments(call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 2400:
        raise ValueError('The memory search was too large.')
    args = json.loads(raw)
    if not isinstance(args, dict) or set(args) != {'query'}:
        raise ValueError('Give a topic to look up in memory.')
    query = args['query']
    if not isinstance(query, str) or not 1 <= len(query.strip()) <= 240 or not query.isprintable():
        raise ValueError('Give a short topic to look up in memory.')
    return {'query': query.strip()}


def journal_messages(db):
    return [{'source': role + '_message', 'id': ident, 'text': text}
            for ident, role, text in db.execute('SELECT id,role,text FROM messages ORDER BY id')]


def approved_memories(db):
    return [{'source': 'approved_memory', 'id': ident, 'text': text}
            for ident, text in db.execute('SELECT id,text FROM memories ORDER BY id')]


def recent_messages(messages):
    chosen = []
    size = 0
    for message in reversed(messages):
        size += len(message['text'])
        if len(chosen) >= 32 or size > 24000:
            break
        chosen.append(message)
    return list(reversed(chosen))


def _terms(text):
    return {word for word in WORDS.findall(text.casefold()) if word not in STOP_WORDS}


def _rank(query, records):
    terms = _terms(query)
    if not terms:
        return []
    frequencies = Counter()
    candidates = []
    for record in records:
        words = _terms(record['text'])
        matched = terms & words
        if matched:
            frequencies.update(matched)
            candidates.append((record, matched, len(words)))
    # A distinctive project or person's name outweighs words shared by many turns.
    weights = {word: 1 + math.log((1 + len(records)) / (1 + count))
               for word, count in frequencies.items()}
    def score(candidate):
        record, matched, length = candidate
        relevance = sum(weights[word] for word in sorted(matched)) / (1 + .12 * math.log1p(length))
        return relevance, record['source'] == 'approved_memory', record['id']
    candidates.sort(key=score, reverse=True)
    return [record for record, _, _ in candidates]


def context_memories(db, query):
    records = approved_memories(db)
    ranked = _rank(query, records) if query else []
    memories = []
    seen = set()
    size = 0
    for record in [*ranked, *reversed(records)]:
        text = record['text']
        key = ' '.join(text.casefold().split())
        if key in seen or size + len(text) > 3200:
            continue
        seen.add(key)
        memories.append(text)
        size += len(text)
        if len(memories) == 16:
            break
    return memories


def _excerpt(text, terms):
    limit = 420
    if len(text) <= limit:
        return text
    position = next((match.start() for match in WORDS.finditer(text)
                     if match.group().casefold() in terms), 0)
    start = min(max(0, position - 90), len(text) - limit)
    end = start + limit
    return ('…' if start else '') + text[start:end] + ('…' if end < len(text) else '')


def lookup(db, query, *, include_recent=True):
    if not query:
        return []
    messages = journal_messages(db)
    if include_recent:
        records = [*approved_memories(db), *messages]
    else:
        # Chat already has the recent window and separately injects approved memories.
        messages = messages[:len(messages) - len(recent_messages(messages))]
        records = messages
    # Include the reply to a matching question even when it only says e.g. “The teal one.”
    replies = {first['id']: second for first, second in zip(messages, messages[1:])
               if first['source'] == 'user_message' and second['source'] == 'assistant_message'}
    ranked = _rank(query, records)
    terms = _terms(query)
    excerpts = []
    seen = set()
    current_query = ' '.join(query.casefold().split())
    for record in ranked:
        group = [record]
        if record['source'] == 'user_message' and record['id'] in replies:
            group.append(replies[record['id']])
        for item in group:
            # Memory corrections use an exact old value and ID. Keep approved
            # notes intact even when they exceed the normal conversation snippet.
            approved = item['source'] == 'approved_memory'
            snippet = item['text'] if approved else _excerpt(item['text'], terms)
            key = ' '.join(snippet.casefold().split())
            if key in seen or (not approved and key == current_query):
                continue
            entry = {**item, 'text': snippet}
            candidate = [*excerpts, entry]
            if len(json.dumps(candidate, ensure_ascii=False)) <= 3100:
                excerpts.append(entry)
                seen.add(key)
            if len(excerpts) == 6:
                return excerpts
    return excerpts


def context_lines(sources, budget):
    """Share a transport's remaining space between the nonempty journal and job sources."""
    groups = []
    for label, records, limit in sources:
        if records:
            prefix = label + ' (data): '
            maximum = min(limit, len(json.dumps(records, ensure_ascii=False)))
            groups.append((prefix, records, maximum))
            budget -= len(prefix) + 1
    demand = sum(limit for _, _, limit in groups)
    lines = []
    for prefix, records, limit in groups:
        allowance = min(limit, max(0, budget) * limit // demand)
        chosen = []
        for record in records:
            candidate = json.dumps([*chosen, record], ensure_ascii=False)
            if len(candidate) <= allowance:
                chosen.append(record)
            elif not chosen:
                # Keep enough of a long, quoted style or excerpt to ground the
                # conversation. Never truncate serialized JSON or a file path.
                if isinstance(record, dict) and 'folder_name' in record:
                    record = {k: v for k, v in record.items() if k not in ('folder', 'folder_name')}
                    if len(json.dumps([record], ensure_ascii=False)) <= allowance:
                        chosen.append(record)
                        continue
                string = record if isinstance(record, str) else record.get('text') if isinstance(record, dict) else None
                if string:
                    low, high = 0, len(string)
                    best = None
                    while low < high:
                        mid = (low + high + 1) // 2
                        piece = string[:mid] + '…'
                        item = piece if isinstance(record, str) else {**record, 'text': piece}
                        if len(json.dumps([item], ensure_ascii=False)) <= allowance:
                            best, low = item, mid
                        else:
                            high = mid - 1
                    if best is not None:
                        chosen.append(best)
        if chosen:
            lines.append(prefix + json.dumps(chosen, ensure_ascii=False))
    return lines


def search(path, request):
    # Tool dispatch runs on a worker thread. SQLite connections belong to their
    # opening thread. Read directly from the same journal that Settings edits.
    uri = Path(path).absolute().as_uri() + '?mode=ro'
    with closing(sqlite3.connect(uri, uri=True)) as db:
        results = lookup(db, request['query'])
    return json.dumps(results, ensure_ascii=False) if results else 'No matching conversation or approved memory was found.'

NOTES = {
    'type':'function', 'name':'memory_notes', 'strict':True,
    'description':'Save, correct or forget an approved personal fact or set the speaking style when the user explicitly asks. '
                  'Use recall_conversation for its existing memory ID and exact previous text.',
    'parameters':{'type':'object','additionalProperties':False,'required':['action','text','id','previous'],
                  'properties':{'action':{'type':'string','enum':['remember','correct','forget','set_style']},
                                'text':{'type':['string','null'], 'description':'Exact words from the current user message to remember.'},
                                'id':{'type':['integer','null']},
                                'previous':{'type':['string','null']}}},
}
NOTES_GUIDANCE = ('Save personal facts only when the user directly asks. Quote the fact from their current '
                  'utterance and use memory_notes. For changes identify the matching approved memory. '
                  'Forgetting a note leaves the separately stored conversation history intact.')


class NoteError(ValueError):
    pass


def note_arguments(call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 9000:
        raise NoteError('Invalid memory change.')
    args = json.loads(raw)
    if not isinstance(args, dict) or set(args) != set(NOTES['parameters']['required']):
        raise NoteError('Invalid memory change.')
    action = args['action']
    if action not in ('remember', 'correct', 'forget', 'set_style'):
        raise NoteError('Choose a supported memory change.')

    def short(value):
        return isinstance(value, str) and 0 < len(value) <= 1000 and bool(value.strip()) and '\x00' not in value

    editing = action in ('forget', 'correct')
    if editing:
        valid_target = short(args['previous']) and type(args['id']) is int and 0 < args['id'] < 2**63
    else:
        valid_target = args['previous'] is None and args['id'] is None
    valid_text = args['text'] is None if action == 'forget' else short(args['text'])
    if not valid_target or not valid_text:
        raise NoteError('Look up a note before changing it. New memories and speaking preferences need only the requested text.')
    return args


def change_note(store, args, utterance):
    action, value = args['action'], args['text']
    if value is not None:
        normalize = lambda text: ' '.join(text.split()).casefold()
        if not utterance or normalize(value) not in normalize(utterance):
            raise NoteError('Use the words you just asked Des to remember.')
    if action == 'set_style':
        if store.personality_preference() != value.strip():
            store.identity(value)
        return 'Saved your requested speaking style for Chat and voice.'
    memories = store.memories()
    if action == 'remember':
        if any(note['text'] == value.strip() for note in memories):
            return 'That memory is already saved.'
        store.remember(value)
        return 'Saved the requested memory.'
    current = next((note for note in memories if note['id'] == args['id']), None)
    if current is None or current['text'] != args['previous']:
        raise NoteError('The saved note changed. Look it up again before editing it.')
    if action == 'correct':
        store.edit_memory(current['id'], value)
        return 'Updated the requested memory.'
    store.forget(current['id'])
    return 'Forgot the saved note. The original conversation is still in Chat.'
