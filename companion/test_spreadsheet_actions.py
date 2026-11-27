import json
from pathlib import Path
import tempfile
import threading
import unittest
import zipfile

from filesystem import FileError, LocalFiles
from spreadsheet_actions import SpreadsheetActions, TOOL, call_arguments


SS = 'http://schemas.openxmlformats.org/spreadsheetml/2006/main'
REL = 'http://schemas.openxmlformats.org/officeDocument/2006/relationships'
SHEET = f'''<worksheet xmlns="{SS}"><sheetData>
<row r="1"><c r="A1" t="s" s="2"><v>0</v></c><c r="B1"><v>20</v></c><c r="C1"><f>B1*2</f><v>40</v></c></row>
<row r="2"><c r="A2" t="inlineStr"><is><t>Footer</t></is></c></row></sheetData></worksheet>'''


class SpreadsheetTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.files = LocalFiles(self.root, self.root / 'state', self.root / 'Trash')
        self.tool = SpreadsheetActions(self.files)
        self.cancel = threading.Event()

    def xlsx(self, sheet=SHEET, signed=False):
        path = self.root / 'report.xlsx'
        with zipfile.ZipFile(path, 'w') as archive:
            archive.writestr('xl/workbook.xml', f'<workbook xmlns="{SS}" xmlns:r="{REL}"><sheets><sheet name="Trial" r:id="worksheet1" sheetId="1"/></sheets></workbook>')
            archive.writestr('xl/_rels/workbook.xml.rels', f'<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="worksheet1" Type="{REL}/worksheet" Target="worksheets/sheet1.xml"/><Relationship Id="s" Type="{REL}/sharedStrings" Target="/xl/sharedStrings.xml"/></Relationships>')
            archive.writestr('xl/worksheets/sheet1.xml', sheet)
            archive.writestr('xl/sharedStrings.xml', f'<sst xmlns="{SS}" count="1" uniqueCount="1"><si><r><t>Old </t></r><r><t>name</t></r><rPh sb="0" eb="2"><t>Phonetic</t></rPh></si></sst>')
            archive.writestr('xl/styles.xml', '<unchanged/>')
            if signed:
                archive.writestr('_xmlsignatures/sig1.xml', '<Signature/>')
        return path

    def request(self, action, path, area=None, **kwargs):
        data = dict.fromkeys(TOOL['parameters']['required'])
        data.update(action=action, path=str(path), range=area, **kwargs)
        validated = call_arguments({'arguments': json.dumps(data)})
        return self.tool.dispatch(validated, self.cancel)

    def test_xlsx_sheet_range_shared_string_and_typed_edit_preserve_other_cells(self):
        path = self.xlsx()
        path.chmod(0o640)
        self.assertEqual(json.loads(self.request('sheets', path)), ['Trial'])
        original = {'A1':'Old name', 'B1':'20', 'C1':'=B1*2', 'A2':'Footer', 'B2':'', 'C2':''}
        self.assertEqual(json.loads(self.request('read', path, 'A1:C2', sheet='Trial')), original)
        for address, expected, value in [('A1', 'Old name', '  <new>!  '), ('B1', '20', 24)]:
            self.assertIn(address, self.request('set', path, address, expected=expected, value=value))
        with zipfile.ZipFile(path) as archive:
            self.assertEqual(archive.read('xl/styles.xml'), b'<unchanged/>')
            xml = archive.read('xl/worksheets/sheet1.xml')
            self.assertIn(b's="2"', xml)
            self.assertIn(b'<f>B1*2</f>', xml)
            self.assertNotIn(b'<v>40</v>', xml)
            self.assertIn(b'fullCalcOnLoad="1"', archive.read('xl/workbook.xml'))
        self.assertEqual(path.stat().st_mode & 0o777, 0o640)
        self.assertEqual(json.loads(self.request('read', path, 'A1:C1')), {'A1':'  <new>!  ', 'B1':'24', 'C1':'=B1*2'})

    def test_edits_invalidate_cross_sheet_formula_caches_without_touching_values(self):
        path = self.xlsx()
        with zipfile.ZipFile(path) as archive:
            parts = {name: archive.read(name) for name in archive.namelist()}
        parts['xl/workbook.xml'] = parts['xl/workbook.xml'].replace(b'</sheets>', b'<sheet name="Audit" r:id="w2" sheetId="2"/></sheets>')
        parts['xl/_rels/workbook.xml.rels'] = parts['xl/_rels/workbook.xml.rels'].replace(
            b'</Relationships>', f'<Relationship Id="w2" Type="{REL}/worksheet" Target="worksheets/sheet2.xml"/></Relationships>'.encode())
        parts['xl/worksheets/sheet2.xml'] = SHEET.replace('B1*2</f><v>40','Trial!B1*3</f><v>60').encode()
        with zipfile.ZipFile(path, 'w') as archive:
            for name, data in parts.items():
                archive.writestr(name, data)
        self.request('set', path, 'B1', sheet='Trial', expected='20', value=24)
        with zipfile.ZipFile(path) as archive:
            other = archive.read('xl/worksheets/sheet2.xml')
            self.assertIn(b'<f>Trial!B1*3</f>', other)
            self.assertNotIn(b'<v>60</v>', other)
            self.assertIn(b'<v>20</v>', other)

    def test_excel_string_escapes_and_editor_lock(self):
        path = self.xlsx()
        value = 'Literal _x0020_ and a CR\rline'
        self.request('set', path, 'A1', expected='Old name', value=value)
        self.assertEqual(json.loads(self.request('read', path, 'A1')), {'A1': value})
        with zipfile.ZipFile(path) as archive:
            self.assertNotIn(b'count=', archive.read('xl/sharedStrings.xml'))
            self.assertNotIn(b'uniqueCount=', archive.read('xl/sharedStrings.xml'))
        (self.root / ('.~lock.' + path.name + '#')).touch()
        with self.assertRaisesRegex(FileError, 'open editor lock'):
            self.request('set', path, 'A1', expected=value, value='new')

    def test_protected_formula_and_stale_edits_leave_original_file(self):
        for sheet, signed, ref, old in [(SHEET, False, 'C1', '=B1*2'), (SHEET, False, 'B1', '99'),
                                        (SHEET, True, 'B1', '20'), (SHEET.replace('<sheetData>','<sheetProtection/><sheetData>'),False,'B1','20'),
                                        (SHEET.replace('</worksheet>', '<mergeCells><mergeCell ref="A1:B1"/></mergeCells></worksheet>'),False,'B1','20')]:
            with self.subTest(ref=ref, old=old, signed=signed):
                path = self.xlsx(sheet, signed)
                before = path.read_bytes()
                with self.assertRaises(FileError):
                    self.request('set', path, ref, expected=old, value=10)
                self.assertEqual(path.read_bytes(), before)
                self.assertEqual(list(self.root.iterdir()), [path])

    def test_delimited_preserves_other_records_bom_multiline_and_line_endings(self):
        path = self.root / 'report.csv'
        original = b'\xef\xbb\xbfName,Score\r\n"Keep\r\nlines",19\r\n"Last","raw"'
        path.write_bytes(original)
        self.assertEqual(json.loads(self.request('read', path, 'A2:B3')), {'A2':'Keep\r\nlines', 'B2':'19', 'A3':'Last', 'B3':'raw'})
        self.request('set', path, 'B2', expected='19', value=20)
        self.assertEqual(path.read_bytes(), original.replace(b',19', b',20'))
        self.request('set', path, 'A3', expected='Last', value='new, "quoted"')
        self.assertTrue(path.read_bytes().endswith(b'"new, ""quoted""",raw'))
        self.assertEqual(json.loads(self.request('read', path, 'A3')), {'A3':'new, "quoted"'})
        with self.assertRaisesRegex(FileError, 'formula'):
            self.request('set', path, 'B2', expected='20', value='=2+2')
        path = self.root / 'table.tsv'
        path.write_text('x\ty\n')
        self.request('set', path, 'B1', expected='y', value='north\tsouth')
        self.assertEqual(self.request('read', path, 'B1'), json.dumps({'B1': 'north\tsouth'}))

    def test_reserved_paths_invalid_cells_cancellation_and_unreadable_inputs(self):
        path = self.xlsx()
        with self.assertRaises(FileError):
            self.request('read', self.root / '.ssh' / 'key.csv', 'A1')
        for area in ['ZZZ100', 'A0', 'A1:C1048576', 'A2:A1', 'C']:
            with self.subTest(area=area), self.assertRaises(FileError):
                self.request('read', path, area)
        with self.assertRaises(FileError):
            self.request('read', path, 'A1', sheet='Does not exist')
        for value in (float('nan'), 10 ** 100, '\ud800', None):
            with self.subTest(value=repr(value)), self.assertRaises(FileError):
                self.request('set', path, 'B1', expected='20', value=value)
        before = path.read_bytes()
        self.cancel.set()
        with self.assertRaises(FileError):
            self.request('set', path, 'B1', expected='20', value=3)
        self.assertEqual(path.read_bytes(), before)
