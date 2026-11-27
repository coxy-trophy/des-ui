"""A fresh overview of the user's work and routines the user has taught Des."""
import json


def function(name, description, properties):
    return {'type':'function', 'name':name, 'description':description, 'strict':True,
            'parameters':{'type':'object', 'additionalProperties':False,
                          'properties':properties, 'required':list(properties)}}


CAPABILITIES = function('capability_status', 'Check tools offered in this conversation, installed helper programs and the current account scope.', {})
CAPABILITY_GUIDANCE = 'Use capability_status when the user asks what you can actually do on this desktop. Report missing programs and distinguish installation from sign-in.'
OVERVIEW = function('work_overview', 'See what is happening across terminals, coding projects and personal tasks right now.', {})
OVERVIEW_GUIDANCE = ('Use work_overview when the conversation turns back to work or spans more than one job. '
                     'It gives live job states, context and commitments. Use the corresponding tool for details or changes.')
ROUTINES = function('personal_routines', 'List, look up, save or forget a reusable workflow the user teaches Des. '
                    'A saved routine contains steps the user can ask Des to carry out later.',
                    {'action':{'type':'string', 'enum':['list','get','save','forget']},
                     'name':{'type':['string','null']},
                     'steps':{'type':['array','null'], 'items':{'type':'string'}},
                     'version':{'type':['integer','null'], 'description':'Current version for replacing or forgetting a routine. Null for a new routine.'}})
ROUTINE_GUIDANCE = ('Use personal_routines to learn a workflow when asked. When the user asks to do it again, '
                    'look it up and use available tools for the steps within their current request. '
                    'A routine has no background authority. Report which steps actually finished.')


class RoutineError(ValueError):
    pass


def arguments(tool, call):
    raw = call.get('arguments')
    if not isinstance(raw, str) or len(raw) > 16000:
        raise RoutineError('The workspace request was too large.')
    args = json.loads(raw)
    if not isinstance(args, dict) or set(args) != set(tool['parameters']['required']):
        raise RoutineError('Invalid workspace request.')
    return args


def capability_arguments(call):
    return arguments(CAPABILITIES, call)


def overview_arguments(call):
    return arguments(OVERVIEW, call)


def routine_arguments(call):
    args = arguments(ROUTINES, call)
    action, name, steps, version = (args[k] for k in ('action','name','steps','version'))
    if action not in ('list','get','save','forget'):
        raise RoutineError('Unrecognized routine action.')
    if action == 'list':
        if any(v is not None for v in (name, steps, version)):
            raise RoutineError('Listing routines needs no other fields.')
        return args
    if not isinstance(name, str) or not 1 <= len(name.strip()) <= 80 or not name.isprintable():
        raise RoutineError('Choose a short name for the routine.')
    args['name'] = name.strip()
    if action == 'save':
        if (not isinstance(steps, list) or not 1 <= len(steps) <= 8
                or any(not isinstance(step, str) or not step.isprintable()
                       or not 1 <= len(step.strip()) <= 320 for step in steps)):
            raise RoutineError('Give one to eight short steps for the routine.')
    elif steps is not None:
        raise RoutineError('Only saving a routine needs steps.')
    if (version is not None and (type(version) is not int or not 1 <= version <= 2**53)
            or action == 'get' and version is not None or action == 'forget' and version is None):
        raise RoutineError('Look up the current version before changing the routine.')
    return args


class Routines:
    def __init__(self, db):
        self.db = db
        db.execute('CREATE TABLE IF NOT EXISTS routines(key TEXT PRIMARY KEY, name TEXT NOT NULL, '
                   'steps TEXT NOT NULL, version INTEGER NOT NULL)')

    def names(self):
        return [name for name, in self.db.execute('SELECT name FROM routines ORDER BY key')]

    def dispatch(self, args):
        action = args['action']
        if action == 'list':
            return json.dumps(self.names(), ensure_ascii=False)
        name = args['name']
        key = name.casefold()
        with self.db:
            self.db.execute('BEGIN IMMEDIATE')
            row = self.db.execute('SELECT name,steps,version FROM routines WHERE key=?', (key,)).fetchone()
            if row is None and action != 'save':
                raise RoutineError('That routine was not found. List the saved names.')
            if action == 'get':
                return json.dumps({'name':row[0], 'steps':json.loads(row[1]), 'version':row[2]}, ensure_ascii=False)
            if row is not None and action == 'save' and json.loads(row[1]) == args['steps']:
                return f'{row[0]} is saved at version {row[2]}.'
            current = row[2] if row else None
            if current != args['version']:
                raise RoutineError('The routine changed. Read its current steps before replacing or forgetting it.')
            if action == 'forget':
                self.db.execute('DELETE FROM routines WHERE key=?', (key,))
                return f'Forgot the routine {row[0]}.'
            if row is None and self.db.execute('SELECT count(*) FROM routines').fetchone()[0] >= 32:
                raise RoutineError('Your routine list is full. Forget an unused routine first.')
            version = (current or 0) + 1
            self.db.execute('INSERT OR REPLACE INTO routines VALUES(?,?,?,?)',
                            (key, name, json.dumps(args['steps'], ensure_ascii=False), version))
            return f'Saved {name} at version {version}.'
