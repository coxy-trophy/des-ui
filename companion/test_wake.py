import unittest

from wake import Utterance


class Detector:
    def __init__(self):
        self.frames = []

    def start(self):
        self.frames.clear()

    def push(self, frame):
        self.frames.append(frame)
        return b'Ds' in self.frames

    def end(self, audio):
        return b'Ds' in self.frames


class UtteranceTests(unittest.TestCase):
    def result(self, frames):
        utterance = Utterance(Detector(), frame_samples=1600)
        return [pcm for frame, speech in frames if (pcm := utterance.push(frame, speech))]

    def test_keeps_words_on_both_sides_of_the_name_and_delivers_once(self):
        for words in [[b'Ds', b'Op', b'Fl'], [b'Op', b'Ds', b'Fl'], [b'Op', b'Fl', b'Ds']]:
            with self.subTest(words=words):
                frames = [(word, True) for word in words] + [(b'  ', False)] * 12
                results = self.result(frames)
                self.assertEqual(len(results), 1)
                self.assertTrue(results[0].startswith(b''.join(words)))

    def test_ordinary_speech_is_discarded_and_short_pauses_stay_inside_the_utterance(self):
        silence = [(b'  ', False)] * 12
        self.assertFalse(self.result([(b'Hi', True)] + silence))
        results = self.result([(b'Op', True), (b'  ', False), (b'Ds', True)] + silence)
        self.assertEqual(len(results), 1)
        self.assertTrue(results[0].startswith(b'Op  Ds'))

    def test_an_overlong_utterance_is_dropped_instead_of_losing_its_prefix(self):
        silence = [(b'  ', False)] * 12
        overlong = [(b'Ds', True)] + [(b'Hi', True)] * 300
        results = self.result(overlong + silence + [(b'Ds', True)] + silence)
        self.assertEqual(len(results), 1)
        self.assertNotIn(b'Hi', results[0])

    def test_a_later_competing_word_can_veto_an_early_keyword(self):
        class DeskDetector(Detector):
            def end(self, audio):
                return False
        utterance = Utterance(DeskDetector(), frame_samples=1600)
        self.assertIsNone(utterance.push(b'Ds', True))
        self.assertTrue(utterance.heard)
        for _ in range(12):
            self.assertIsNone(utterance.push(b'  ', False))
