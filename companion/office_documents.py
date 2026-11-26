"""Read and edit paragraph text without converting office documents."""

from pathlib import Path
from xml.dom import Node, minidom
from xml.parsers.expat import ExpatError
import zipfile


MEMBERS = {'.docx': 'word/document.xml', '.odt': 'content.xml'}
WORD = {
    'http://schemas.openxmlformats.org/wordprocessingml/2006/main',
    'http://purl.oclc.org/ooxml/wordprocessingml/main',
}
ODF_TEXT = 'urn:oasis:names:tc:opendocument:xmlns:text:1.0'
ODF_OFFICE = 'urn:oasis:names:tc:opendocument:xmlns:office:1.0'
XML = 'http://www.w3.org/XML/1998/namespace'
MAX_XML = 8 * 1024 * 1024
MAX_TEXT = 2 * 1024 * 1024
MAX_PACKAGE = 256 * 1024 * 1024


class DocumentError(ValueError):
    """An app-authored error suitable for a tool result."""


def member(path: Path):
    return MEMBERS.get(path.suffix.casefold())


def document(archive, content):
    info = archive.getinfo(content)
    if info.file_size > MAX_XML:
        raise DocumentError('The document text is too large for a direct edit.')
    xml = archive.read(info).decode('utf-8-sig')
    if '<!DOCTYPE' in xml or '<!ENTITY' in xml:
        raise DocumentError('This document uses unsupported XML declarations.')
    return minidom.parseString(xml)


def paragraphs(doc, content):
    if content == MEMBERS['.docx']:
        root = next((element for element in doc.documentElement.childNodes
                     if element.namespaceURI in WORD and element.localName == 'body'), None)
        if root is None:
            raise DocumentError('The Word document has no readable body.')
        return [p for p in root.getElementsByTagNameNS('*', 'p') if p.namespaceURI in WORD]
    roots = doc.getElementsByTagNameNS(ODF_OFFICE, 'text')
    if not roots:
        raise DocumentError('The OpenDocument file has no readable body.')
    return [p for p in roots[0].getElementsByTagNameNS(ODF_TEXT, '*') if p.localName in ('p', 'h')]


def runs(paragraph):
    """Return displayed text alongside its editable XML text nodes."""
    pending = list(reversed(paragraph.childNodes))
    while pending:
        node = pending.pop()
        if node.nodeType == Node.ELEMENT_NODE:
            name, namespace = node.localName, node.namespaceURI
            if ((namespace in WORD and name in ('p', 'del', 'moveFrom'))
                    or (namespace == ODF_TEXT and name in ('p', 'h', 'note'))):
                continue
            if namespace in WORD and name in ('tab', 'br', 'cr'):
                yield ('\t' if name == 'tab' else '\n'), None
                continue
            if namespace == ODF_TEXT and name in ('s', 'tab', 'line-break'):
                if name == 's':
                    count = int(node.getAttributeNS(ODF_TEXT, 'c') or '1')
                    if not 1 <= count <= 32768:
                        raise DocumentError('The document contains unsupported spacing.')
                    yield ' ' * count, None
                else:
                    yield ('\t' if name == 'tab' else '\n'), None
                continue
        if node.nodeType in (Node.TEXT_NODE, Node.CDATA_SECTION_NODE):
            parent = node.parentNode
            if (parent.namespaceURI in WORD and parent.localName == 't'
                    or paragraph.namespaceURI == ODF_TEXT):
                yield node.data, node
        else:
            pending.extend(reversed(node.childNodes))


def bounded_runs(paragraph):
    count = 0
    for text, node in runs(paragraph):
        count += len(text)
        if count > MAX_TEXT:
            raise DocumentError('The document contains a paragraph that is too large for direct editing.')
        yield text, node


def read(input_file, content):
    try:
        with zipfile.ZipFile(input_file) as archive, document(archive, content) as doc:
            extracted = []
            count = 0
            for paragraph in paragraphs(doc, content):
                text = ''.join(part for part, _ in bounded_runs(paragraph))
                count += len(text) + 1
                if count > MAX_TEXT:
                    raise DocumentError('The document contains too much text for a direct read.')
                extracted.append(text)
            return '\n'.join(extracted)
    except (zipfile.BadZipFile, KeyError, RuntimeError, ExpatError, ValueError) as error:
        if isinstance(error, DocumentError):
            raise
        raise DocumentError('That office document could not be read.') from None


def change_paragraph(doc, content, expected, replacement):
    matches = []
    for paragraph in paragraphs(doc, content):
        parts = list(bounded_runs(paragraph))
        text = ''.join(part for part, _ in parts)
        start = text.find(expected)
        if start == -1:
            continue
        if matches or text.find(expected, start + 1) != -1:
            raise DocumentError('The old text matches more than once. Include nearby words.')
        matches.append((parts, start))
    if not matches:
        raise DocumentError('The old text was not found in one paragraph. Read the file again.')

    parts, start = matches[0]
    end = start + len(expected)
    position = 0
    inserted = False
    for text, node in parts:
        stop = position + len(text)
        if position < end and stop > start:
            if node is None:
                raise DocumentError('Choose text that does not cross a tab, line break, or special space.')
            insert = replacement if not inserted else ''
            inserted = True
            node.data = text[:max(0, start - position)] + insert + text[max(0, end - position):]
            if node.parentNode.namespaceURI in WORD and node.data != node.data.strip():
                node.parentNode.setAttributeNS(XML, 'xml:space', 'preserve')
        position = stop


def replace(input_file, output, content, expected, replacement, cancel):
    if any(ord(char) < 32 or char in ('\ufffe', '\uffff') for char in replacement):
        raise DocumentError('Replace words within a paragraph or heading without adding control characters.')
    try:
        with zipfile.ZipFile(input_file) as source, document(source, content) as doc:
            entries = source.infolist()
            names = {info.filename for info in entries}
            if (len(entries) > 8000 or len(entries) != len(names)
                    or sum(info.file_size for info in entries) > MAX_PACKAGE):
                raise DocumentError('That office document exceeds the processing limits.')
            if any(name.startswith('_xmlsignatures/') or name == 'META-INF/documentsignatures.xml' for name in names):
                raise DocumentError('Editing would invalidate this document’s digital signature.')
            change_paragraph(doc, content, expected, replacement)
            with zipfile.ZipFile(output, 'w') as target:
                target.comment = source.comment
                for info in entries:
                    if cancel.is_set():
                        raise DocumentError('The document edit was cancelled.')
                    if info.filename == content:
                        target.writestr(info, doc.toxml(encoding='UTF-8'))
                    else:
                        with source.open(info) as entry, target.open(info, 'w') as copy:
                            while chunk := entry.read(65536):
                                if cancel.is_set():
                                    raise DocumentError('The document edit was cancelled.')
                                copy.write(chunk)
    except (zipfile.BadZipFile, KeyError, RuntimeError, ExpatError, ValueError) as error:
        if isinstance(error, DocumentError):
            raise
        raise DocumentError('That office document could not be edited.') from None
