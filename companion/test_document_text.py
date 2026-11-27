from pathlib import Path
import base64
import json
import os
import struct
import tempfile
import threading
import unittest
from unittest.mock import patch

import document_text as docs
from filesystem import FileError, LocalFiles


def pdf_pages(*words):
    objects = [b'<< /Type /Catalog /Pages 2 0 R >>', b'', b'<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>']
    kids = []
    for word in words:
        page_id = len(objects) + 1
        kids.append(f'{page_id} 0 R')
        page = (f'<< /Type /Page /Parent 2 0 R /Resources << /Font << /F 3 0 R >> >> '
                f'/MediaBox [0 0 600 800] /Contents {page_id + 1} 0 R >>')
        content = f'BT /F 18 Tf 60 700 Td ({word}) Tj ET'.encode('ascii')
        objects.extend([page.encode('ascii'), f'<< /Length {len(content)} >>\nstream\n'.encode() + content + b'\nendstream'])
    objects[1] = f'<< /Type /Pages /Kids [{" ".join(kids)}] /Count {len(kids)} >>'.encode('ascii')
    data = bytearray(b'%PDF-1.4\n')
    offsets = [0]
    for index, body in enumerate(objects, 1):
        offsets.append(len(data))
        data.extend(f'{index} 0 obj\n'.encode() + body + b'\nendobj\n')
    xref = len(data)
    data.extend(f'xref\n0 {len(offsets)}\n0000000000 65535 f \n'.encode())
    for offset in offsets[1:]:
        data.extend(f'{offset:010d} 00000 n \n'.encode())
    data.extend(f'trailer\n<< /Size {len(offsets)} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n'.encode())
    return data


PNG = base64.b64decode('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO20eq8AAAAASUVORK5CYII=')


class TestDocumentText(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.TemporaryDirectory()
        self.addCleanup(self.dir.cleanup)
        self.home = Path(self.dir.name)
        self.files = LocalFiles(self.home, self.home / 'state', self.home / 'Trash')
        self.cancel = threading.Event()

    def ask(self, action, path, page=None, offset=None):
        args = dict(action=action, path=str(path), page=page, offset=offset)
        args = docs.call_arguments({'arguments': json.dumps(args)})
        return docs.dispatch(self.files, args, self.cancel)

    @unittest.skipUnless(Path(docs.PDFTOTEXT).is_file() and Path(docs.PRLIMIT).is_file(), 'requires Poppler and prlimit')
    def test_real_poppler_reads_only_the_requested_page(self):
        path = self.home / 'Meeting.pdf'
        path.write_bytes(pdf_pages('First page', 'Second page'))
        result = self.ask('pdf_page', path, 2)
        self.assertIn('PDF page 2', result)
        self.assertIn('Second page', result)
        self.assertNotIn('First page', result)
        with self.assertRaises(FileError):
            self.ask('pdf_page', path, 9)
        with self.assertRaisesRegex(FileError, 'offset'):
            self.ask('pdf_page', path, 1, 100)

    def test_ocr_uses_pinned_image_and_returns_chunks(self):
        path = self.home / 'scanned.png'
        path.write_bytes(PNG)
        def recognize(argv, stream, cancel):
            self.assertEqual(argv[1:], ['stdin', 'stdout', '-l', 'eng'])
            self.assertEqual(os.lseek(stream.fileno(), 0, os.SEEK_CUR), 0)
            self.assertEqual(stream.read(), PNG)
            return 'X' * 2450
        with patch.object(docs, '_extract', recognize):
            self.assertIn('Next offset: 2400', self.ask('image_ocr', path))
            self.assertTrue(self.ask('image_ocr', path, offset=2400).endswith('X' * 50))
            with self.assertRaisesRegex(FileError, 'offset'):
                self.ask('image_ocr', path, 2)
        with patch.object(docs, '_extract', return_value=''):
            self.assertIn('no printed text', self.ask('image_ocr', path))

    def test_size_signature_protected_paths_and_cancel(self):
        secret = self.home / '.ssh' / 'private.pdf'
        secret.parent.mkdir()
        secret.write_bytes(pdf_pages('Protected'))
        link = self.home / 'link.pdf'
        link.symlink_to(secret)
        with self.assertRaises(FileError):
            self.ask('pdf_page', link)
        path = self.home / 'report.png'
        path.write_bytes(PNG[:16] + struct.pack('>II', 16000, 16000) + PNG[24:])
        with self.assertRaisesRegex(FileError, '24 megapixels'):
            self.ask('image_ocr', path)
        path.write_text('this is a tesseract list, not an image')
        with self.assertRaisesRegex(FileError, 'supported PNG'):
            self.ask('image_ocr', path)
        path.write_bytes(PNG)
        with patch.object(docs, 'TESSERACT', '/nonexistent/companion-fixture'):
            with self.assertRaisesRegex(FileError, 'tesseract-ocr'):
                self.ask('image_ocr', path)
        pdf = self.home / 'large.pdf'
        with pdf.open('wb') as file:
            file.truncate(docs.MAX_INPUT + 1)
        with self.assertRaisesRegex(FileError, '32 MiB'):
            self.ask('pdf_page', pdf)
        self.cancel.set()
        with self.assertRaisesRegex(FileError, 'cancelled'):
            self.ask('image_ocr', path)

    @unittest.skipUnless(Path(docs.PRLIMIT).is_file(), 'requires prlimit')
    def test_decoder_is_cancelled_and_reaped(self):
        helper = self.home / 'reader'
        helper.write_text('#!/bin/sh\nexec /bin/sleep 10\n')
        helper.chmod(0o700)
        timer = threading.Timer(.15, self.cancel.set)
        timer.start()
        self.addCleanup(timer.join)
        with tempfile.TemporaryFile() as source, self.assertRaisesRegex(FileError, 'cancelled'):
            docs._extract([str(helper)], source, self.cancel)


if __name__ == '__main__':
    unittest.main()
