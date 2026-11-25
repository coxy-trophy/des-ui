"""Local, bounded capture of the utterance containing Des."""
from collections import deque
import ctypes as c
import os
from pathlib import Path
import subprocess
import threading
from typing import NamedTuple

RATE = 16000
MAX_SECONDS = 20
NAME_SCORE_MARGIN = 140


class Match(NamedTuple):
    word: bytes
    first: int
    last: int
    score: int

    def overlaps(self, other):
        shared = min(self.last, other.last) - max(self.first, other.first) + 1
        return shared > 0 and shared * 2 >= self.last - self.first + 1


class Utterance:
    def __init__(self, detector, frame_samples):
        self.detector = detector
        self.prefix = deque(maxlen=max(1, RATE * 3 // (10 * frame_samples)))
        self.end_frames = max(1, RATE * 4 // (5 * frame_samples))
        self.limit = RATE * MAX_SECONDS // frame_samples
        self.frames = None
        self.heard = False
        self.dropped = False
        self.silent = 0

    def push(self, frame, speech):
        if self.frames is None:
            if not speech:
                self.prefix.append(frame)
                return None
            self.detector.start()
            self.frames = list(self.prefix)
            self.prefix.clear()
            for before in self.frames:
                self.heard = self.detector.push(before) or self.heard
        if not self.dropped:
            if len(self.frames) >= self.limit:
                self.dropped = True
                self.frames.clear()
            else:
                self.frames.append(frame)
                self.heard = self.detector.push(frame) or self.heard

        self.silent = 0 if speech else self.silent + 1
        if self.silent < self.end_frames:
            return None
        audio = b''.join(self.frames) if not self.dropped else b''
        matched = self.detector.end(audio)
        result = audio if matched and audio else None
        self.frames = None
        self.heard = self.dropped = False
        self.silent = 0
        return result


class PocketSphinx:
    def __init__(self, model=None):
        self.lib = c.CDLL('libpocketsphinx.so.5')
        self.decoder = self.vad = None
        if model is None:
            model = Path(os.environ.get('POCKETSPHINX_PATH') or '/usr/share/pocketsphinx/model') / 'en-us'
        model = Path(model)
        hmm = model / 'en-us'
        dictionary = model / 'cmudict-en-us.dict'
        self.words_model = model / 'en-us.lm.bin'
        self.loaded_words = False
        if not all(path.is_file() for path in (hmm / 'feat.params', dictionary, self.words_model)):
            raise OSError('The local English speech model is missing')

        ptr, string, integer, size = c.c_void_p, c.c_char_p, c.c_int, c.c_size_t
        signatures = (
            ('ps_config_init', ptr, [ptr]),
            ('ps_config_free', integer, [ptr]),
            ('ps_config_set_str', ptr, [ptr, string, string]),
            ('ps_config_set_float', ptr, [ptr, string, c.c_double]),
            ('ps_init', ptr, [ptr]),
            ('ps_free', integer, [ptr]),
            ('ps_add_word', integer, [ptr, string, string, integer]),
            ('ps_add_kws', integer, [ptr, string, string]),
            ('ps_add_lm_file', integer, [ptr, string, string]),
            ('ps_activate_search', integer, [ptr, string]),
            ('ps_start_utt', integer, [ptr]),
            ('ps_process_raw', integer, [ptr, string, size, integer, integer]),
            ('ps_end_utt', integer, [ptr]),
            ('ps_seg_iter', ptr, [ptr]),
            ('ps_seg_next', ptr, [ptr]),
            ('ps_seg_word', string, [ptr]),
            ('ps_seg_frames', None, [ptr, ptr, ptr]),
            ('ps_seg_prob', integer, [ptr, ptr, ptr, ptr]),
            ('ps_vad_init', ptr, [integer, integer, c.c_double]),
            ('ps_vad_free', integer, [ptr]),
            ('ps_vad_frame_size', size, [ptr]),
            ('ps_vad_classify', integer, [ptr, string]),
        )
        for name, result, arguments in signatures:
            function = getattr(self.lib, name)
            function.restype, function.argtypes = result, arguments

        config = self.lib.ps_config_init(None)
        if not config:
            raise OSError('Could not configure local speech recognition')
        try:
            self.lib.ps_config_set_str(config, b'hmm', os.fsencode(hmm))
            self.lib.ps_config_set_str(config, b'dict', os.fsencode(dictionary))
            self.lib.ps_config_set_str(config, b'loglevel', b'FATAL')
            self.lib.ps_config_set_float(config, b'samprate', RATE)
            self.decoder = self.lib.ps_init(config)
        finally:
            self.lib.ps_config_free(config)
        if not self.decoder:
            raise OSError('Could not start local speech recognition')

        try:
            self.vad = self.lib.ps_vad_init(1, RATE, 0.03)
            if not self.vad:
                raise OSError('Could not start local voice detection')
            self.frame_samples = self.lib.ps_vad_frame_size(self.vad)
            self._check(self.lib.ps_add_word(self.decoder, b'desname', b'D EH Z', 0))
            # Pure configuration, held in memory like the audio.
            with os.fdopen(os.memfd_create('des-wake-words', os.MFD_CLOEXEC), 'wb') as keywords:
                keywords.write(b'desname /1e-7/\ndesk /1e-14/\ndesks /1e-14/\ndoes /1e-14/\n')
                keywords.flush()
                self._check(self.lib.ps_add_kws(self.decoder, b'des-wake',
                                               os.fsencode(f'/proc/self/fd/{keywords.fileno()}')))
            self._check(self.lib.ps_activate_search(self.decoder, b'des-wake'))
        except (OSError, ValueError):
            self.close()
            raise

    @staticmethod
    def _check(result):
        if result < 0:
            raise OSError('Local speech recognition failed')
        return result

    def speech(self, frame):
        if len(frame) != self.frame_samples * 2:
            raise ValueError('Invalid microphone frame')
        return self._check(self.lib.ps_vad_classify(self.vad, frame)) == 1

    def start(self):
        self._check(self.lib.ps_start_utt(self.decoder))

    def push(self, frame):
        self._check(self.lib.ps_process_raw(self.decoder, frame, len(frame) // 2, 0, 0))
        return bool(self.name_matches())

    def segments(self):
        found = []
        segment = self.lib.ps_seg_iter(self.decoder)
        while segment:
            first, last = c.c_int(), c.c_int()
            self.lib.ps_seg_frames(segment, c.byref(first), c.byref(last))
            score = self.lib.ps_seg_prob(segment, None, None, None)
            found.append(Match(self.lib.ps_seg_word(segment).strip(), first.value, last.value, score))
            segment = self.lib.ps_seg_next(segment)
        return found

    def name_matches(self):
        segments = self.segments()
        competitors = [match for match in segments if match.word != b'desname']
        return [match for match in segments if match.word == b'desname'
                and not any(match.overlaps(other) and other.score >= match.score - NAME_SCORE_MARGIN
                            for other in competitors)]

    def end(self, audio):
        self._check(self.lib.ps_end_utt(self.decoder))
        candidates = self.name_matches() if audio else []
        if not candidates:
            return False
        # An embedded syllable can score as a name before the following
        # consonant is heard. Inspect the overlapping whole word on a hit.
        if not self.loaded_words:
            self._check(self.lib.ps_add_lm_file(self.decoder, b'words', os.fsencode(self.words_model)))
            self.loaded_words = True
        self._check(self.lib.ps_activate_search(self.decoder, b'words'))
        try:
            self.start()
            self._check(self.lib.ps_process_raw(self.decoder, audio, len(audio) // 2, 0, 1))
            self._check(self.lib.ps_end_utt(self.decoder))
            desks = [match for match in self.segments() if match.word in (b'desk', b'desks', b"desk's")]
            return any(not any(match.overlaps(desk) for desk in desks) for match in candidates)
        finally:
            self._check(self.lib.ps_activate_search(self.decoder, b'des-wake'))

    def close(self):
        if self.vad:
            self.lib.ps_vad_free(self.vad)
            self.vad = None
        if self.decoder:
            self.lib.ps_free(self.decoder)
            self.decoder = None


class WakeListener:
    def __init__(self, emit):
        self.emit = emit
        self.stopped = threading.Event()
        self.lock = threading.Lock()
        self.process = None

    def start(self):
        threading.Thread(target=self.run, daemon=True, name='companion-wake').start()

    def run(self):
        from voice import PipeWireAudio
        detector = process = None
        try:
            detector = PocketSphinx()
            utterance = Utterance(detector, detector.frame_samples)
            with self.lock:
                if self.stopped.is_set():
                    return
                process = self.process = PipeWireAudio._spawn('pw-record', rate=RATE,
                    stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
            self.emit('listening', None)
            size = detector.frame_samples * 2
            while not self.stopped.is_set():
                frame = process.stdout.read(size)
                if len(frame) != size:
                    raise OSError('The microphone stream ended')
                heard = utterance.heard
                audio = utterance.push(frame, detector.speech(frame))
                if self.stopped.is_set():
                    return
                if audio is not None:
                    # The detector has relinquished the microphone before Live can start.
                    self.release()
                    self.emit('utterance', audio)
                    return
                if utterance.heard and not heard:
                    self.emit('heard', None)
                elif heard and not utterance.heard:
                    self.emit('listening', None)
        except (OSError, ValueError, AttributeError):
            if not self.stopped.is_set():
                self.emit('unavailable', None)
        finally:
            self.release()
            if detector is not None:
                detector.close()

    def release(self):
        from voice import PipeWireAudio
        with self.lock:
            process, self.process = self.process, None
            if process is not None:
                PipeWireAudio._kill(process)

    def stop(self):
        self.stopped.set()
        self.release()
