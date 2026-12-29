"""Test inline image previews in Chromium using a temporary Files notebook.

The released CLI handles all writes. The browser bridge replaces Tauri IPC.
For HEIC and HEIF, canvas-generated JPEGs stand in for the native decoder output.
"""
import base64
from contextlib import closing
import json
import os
from pathlib import Path
import re
import sqlite3
import struct
import subprocess
import tempfile
import zlib

from playwright.sync_api import expect, sync_playwright

ROOT = Path(__file__).resolve().parents[1]
CLI = os.getenv('NOTES_CLI', str(ROOT / 'target/release/notes'))
UI = (ROOT / 'notes-desktop/ui/index.html').as_uri()


def png(width, color):
    """A wide, short RGB swatch. Its width identifies the image actually decoded."""
    def chunk(tag, data):
        return (struct.pack('>I', len(data)) + tag + data
                + struct.pack('>I', zlib.crc32(tag + data)))
    header = struct.pack('>IIBBBBB', width, 96, 8, 2, 0, 0, 0)
    pixels = (b'\0' + bytes(color) * width) * 96
    return (b'\x89PNG\r\n\x1a\n' + chunk(b'IHDR', header)
            + chunk(b'IDAT', zlib.compress(pixels)) + chunk(b'IEND', b''))


BRIDGE = """
window.liveUrls = new Map()
const create = URL.createObjectURL.bind(URL), revoke = URL.revokeObjectURL.bind(URL)
URL.createObjectURL = blob => {
    const url = create(blob)
    liveUrls.set(url, blob.type)
    return url
}
URL.revokeObjectURL = url => {liveUrls.delete(url); revoke(url)}
window.reads = []
window.inFlight = window.peakReads = 0
window.__TAURI__ = {core: {invoke: async (cmd, args) => {
    if (cmd !== 'preview_image') return window.callRust(cmd, args)
    // Count synchronously, including any requests still waiting for Python.
    window.reads.push(args.id)
    window.peakReads = Math.max(window.peakReads, ++window.inFlight)
    const {holdNext, failNext} = window
    window.holdNext = window.failNext = false
    try {
        const data = await window.callRust(cmd, args)
        if (holdNext) {
            await new Promise(resolve => window.releasePreview = resolve)
            delete window.releasePreview
        }
        if (typeof failNext === 'string') throw failNext
        if (failNext) throw Error('The saved image could not be read.')
        return Uint8Array.from(atob(data), c => c.charCodeAt(0)).buffer
    } finally {
        window.inFlight--
    }
}}}
"""


def test(browser, db):
    errors, commands = [], []
    jpeg_previews = {}

    def request(command, payload):
        commands.append(command)
        if command == 'preview_image':
            assert set(payload) == {'id'}, payload
            note = payload['id']
            with closing(sqlite3.connect(db.as_uri() + '?mode=ro', uri=True)) as conn:
                chunks = conn.execute("""
                    SELECT c.data FROM file_chunks c JOIN file_events e USING(note_id)
                    WHERE c.note_id=? AND e.status='complete' ORDER BY c.chunk_index
                """, (note,))
                content = b''.join(row[0] for row in chunks)
            assert content, 'Expected a completed image'
            if note in jpeg_previews:
                return jpeg_previews[note]
            return base64.b64encode(content).decode('ascii')
        assert command in ('notes', 'file_op'), command
        action = 'request' if command == 'notes' else 'file-request'
        result = subprocess.run([CLI, '--db', db, '--actor', 'You', action],
                                input=json.dumps(payload['request']), text=True,
                                capture_output=True, timeout=10)
        assert result.returncode == 0, result.stderr
        return json.loads(result.stdout)

    def file_op(op, **args):
        return request('file_op', dict(request=dict(op=op, **args)))

    def start():
        page = browser.new_page(viewport=dict(width=1060, height=760))
        page.set_default_timeout(5000)
        page.on('pageerror', lambda error: errors.append(str(error)))
        page.expose_function('callRust', request)
        page.add_init_script(BRIDGE)
        page.goto(UI)
        return page

    def save(name, data):
        with page.expect_file_chooser() as chooser:
            page.locator('#pickFile').click()
        chooser.value.set_files(dict(name=name, mimeType='image/png', buffer=data))
        page.locator('#fileStart').click()
        expect(page.locator('#fileTransfer')).to_contain_text('File saved')
        page.locator('#fileDismiss').click()
        return request('notes', dict(request=dict(op='list', q=name)))['items'][0]['id']

    # Import both levels using the real picker. No original files exist on disk.
    page = start()
    expect(page.locator('.blank')).to_be_visible()
    root = save('Kitchen.png', png(800, (21, 104, 91)))
    page.locator(f'#feed [data-id="{root}"]').click()
    expect(page.locator('#current h1')).to_have_text('Kitchen.png')
    child = save('After repairs.png', png(960, (216, 128, 54)))
    assert not page.evaluate('window.reads'), 'Preview bytes fetched without a click'

    def fixture(name, data, cancel=False):
        note = file_op('begin', name=name, size=len(data), parent_id=root)['id']
        if cancel:
            file_op('stop', id=note, reason='cancelled')
        else:
            file_op('chunk', id=note, index=0, data=base64.b64encode(data).decode('ascii'))
            file_op('finish', id=note)
        return note

    other = fixture('Before repairs.png', png(720, (37, 79, 132)))
    unsupported = fixture('Invoice.txt', b'plain text')
    cancelled = fixture('Cancelled.png', b'unfinished', cancel=True)
    broken = fixture('Broken.png', b'\x89PNG\r\n\x1a\ntruncated')
    plain = request('notes', dict(request=dict(op='add', text='Just text.png', parent_id=root)))['id']
    cancelled_heif = fixture('Unfinished.HEIF', b'unfinished', cancel=True)
    heic = fixture('Roof.HEIC', b'opaque HEIC original')
    heif = fixture('Door.HeIf', b'opaque HEIF original')
    for note, width in [(heic, 560), (heif, 640)]:
        jpeg_previews[note] = page.evaluate("""width => {
            const canvas = document.createElement('canvas')
            canvas.width = width
            canvas.height = 96
            return canvas.toDataURL('image/jpeg').split(',')[1]
        }""", width)
        assert base64.b64decode(jpeg_previews[note]).startswith(b'\xff\xd8')
    page.close()

    # A fresh browser context has no selected files, old DOM or blob URLs.
    page = start()
    loc = page.locator
    home_row = loc(f'#feed button.row[data-id="{root}"]')
    title = loc('#current h1 button.previewToggle')
    image = loc('img.previewImage')

    def article(note):
        return loc(f'#feed article[data-id="{note}"]')

    entry = article(child).locator('button.previewToggle')
    alternate = article(other).locator('button.previewToggle')
    roof = article(heic).locator('button.previewToggle')
    door = article(heif).locator('button.previewToggle')

    def open_note():
        expect(home_row).to_be_visible()
        expect(home_row.locator('.previewToggle')).to_have_count(0)
        home_row.click()
        for button, name in [(title, 'Kitchen.png'), (entry, 'After repairs.png')]:
            expect(button).to_have_accessible_name(re.compile(re.escape(name)))
            expect(button).to_have_attribute('aria-expanded', 'false')
        expect(image).to_have_count(0)

    def expanded(button, width, mime='image/png'):
        expect(button).to_have_attribute('aria-expanded', 'true')
        expect(image).to_have_count(1)
        expect(image).to_be_visible()
        expect(image).to_have_js_property('naturalWidth', width)
        expect(image).to_have_attribute('src', re.compile('^blob:'))
        src = image.get_attribute('src')
        assert page.evaluate('url => liveUrls.get(url)', src) == mime
        return src

    def cleared():
        expect(image).to_have_count(0)
        page.wait_for_function('liveUrls.size === 0')

    def reads(*expected):
        actual = page.evaluate('window.reads')
        assert actual == list(expected), f'Expected preview reads {expected}, got {actual}'

    def hold(button, note, fail=False):
        page.evaluate("""fail => {
            window.reads = []
            window.holdNext = true
            window.failNext = fail
        }""", fail)
        button.click()
        page.wait_for_function('typeof window.releasePreview === "function"')
        reads(note)

    def release(first, *additional):
        reads(first)
        page.evaluate("""async () => {
            window.releasePreview()
            // Let the resolved promise and any queued work run before checking for idle.
            await new Promise(requestAnimationFrame)
        }""")
        page.wait_for_function('window.inFlight === 0')
        reads(first, *additional)
        assert page.evaluate('window.peakReads') == 1

    def fits():
        assert page.evaluate("""() => document.documentElement.scrollWidth <= innerWidth &&
            ['#current', '#feed'].every(s => {
                const node = document.querySelector(s)
                return node.scrollWidth <= node.clientWidth
            })""")

    open_note()
    for note in [unsupported, cancelled, cancelled_heif, plain]:
        expect(article(note)).to_be_visible()
        expect(article(note).locator('.previewToggle')).to_have_count(0)
    expect(article(unsupported).locator('.fileExport')).to_be_enabled()
    expect(article(cancelled).locator('.fileExport')).to_have_count(0)
    reads()

    entry.click()
    expanded(entry, 960)
    expect(article(child).locator('img.previewImage')).to_be_visible()
    entry.click()
    expect(entry).to_have_attribute('aria-expanded', 'false')
    cleared()
    reads(child)

    page.set_viewport_size(dict(width=370, height=780))
    title.press('Enter')
    previous = expanded(title, 800)
    fits()
    entry.press('Enter')
    expanded(entry, 960)
    expect(title).to_have_attribute('aria-expanded', 'false')
    page.wait_for_function('url => !liveUrls.has(url)', arg=previous)
    fits()
    entry.press('Space')
    cleared()
    print('PASS  Saved root and child previews, click and keyboard toggles, narrow layout, URL cleanup')

    # A queued HEIC needs its own JPEG type even when the active read was PNG.
    hold(title, root)
    roof.click()
    release(root, heic)
    preview = expanded(roof, 560, 'image/jpeg')
    old_button = roof.element_handle()
    page.evaluate("window.dispatchEvent(new Event('focus'))")
    page.wait_for_function('node => !node.isConnected', arg=old_button)
    assert expanded(roof, 560, 'image/jpeg') == preview
    reads(root, heic)
    door.click()
    expanded(door, 640, 'image/jpeg')
    entry.click()
    expanded(entry, 960)
    reads(root, heic, heif, child)
    entry.click()
    cleared()

    # Closing the queued selection also discards a late native result.
    hold(roof, heic)
    door.click()
    door.click()
    release(heic)
    cleared()
    missing = 'HEIC preview needs a local decoder. Export a copy to open this file.'
    page.evaluate('message => window.failNext = message', missing)
    roof.click()
    expect(article(heic).locator('.previewError')).to_have_text(missing)
    expect(article(heic).locator('.fileExport')).to_be_enabled()
    cleared()
    assert not page.evaluate('window.hasPendingNotes()')
    door.click()
    expanded(door, 640, 'image/jpeg')
    door.click()
    cleared()
    print('PASS  HEIC and HEIF JPEG replies, reuse on focus, switching, cancellation and decoder fallback')

    # Hold the root read open. The first and last queued choices differ, so
    # taking the oldest pending request or replaying all 40 both fail.
    hold(title, root)
    for _ in range(20):
        entry.click()
        alternate.click()
    expect(alternate).to_have_attribute('aria-expanded', 'true')
    release(root, other)
    expanded(alternate, 720)
    reads(root, other)
    alternate.click()
    cleared()

    # Hold the decoder once, after the first IPC read has already finished.
    page.evaluate("""() => {
        window.reads = []
        const decode = HTMLImageElement.prototype.decode
        HTMLImageElement.prototype.decode = async function() {
            HTMLImageElement.prototype.decode = decode
            await new Promise(resolve => window.resumeDecode = resolve)
            return decode.call(this)
        }
    }""")
    title.click()
    page.wait_for_function('!!window.resumeDecode && window.inFlight === 0')
    alternate.click()
    entry.click()
    reads(root)
    page.evaluate('window.resumeDecode()')
    expanded(entry, 960)
    reads(root, child)
    page.keyboard.press('Escape')
    cleared()

    # Closing or leaving the detail cancels the waiting selection completely.
    for navigate in (False, True):
        hold(title, root)
        entry.click()
        expect(entry).to_have_attribute('aria-expanded', 'true')
        if navigate:
            loc('#home').click()
            expect(home_row).to_be_visible()
        else:
            entry.click()
            expect(entry).to_have_attribute('aria-expanded', 'false')
        release(root)
        cleared()
        if navigate:
            open_note()

    # A stale rejection must free the reader and leave the new choice intact.
    hold(title, root, fail=True)
    entry.click()
    release(root, child)
    expanded(entry, 960)
    expect(loc('.previewError')).to_have_count(0)
    entry.click()
    cleared()
    print('PASS  Forty selections, one active read, latest selection only, cancellation and recovery')

    # A new detail can select another image before the old view's read returns.
    hold(entry, child)
    loc('#home').click()
    open_note()
    title.click()
    expect(title).to_have_attribute('aria-expanded', 'true')
    release(child, root)
    expanded(title, 800)
    expect(entry).to_have_attribute('aria-expanded', 'false')
    loc('#back').click()
    expect(home_row).to_be_visible()
    cleared()

    for failed in [False, True]:
        open_note()
        page.evaluate('fail => window.failNext = fail', failed)
        button = entry if failed else article(broken).locator('button.previewToggle')
        button.click()
        message = loc('.previewError:visible, [role=status]:visible').first
        expect(message).to_have_text(re.compile(r'\S'))
        expect(message).not_to_contain_text(re.compile('loading|opening', re.I))
        cleared()
        assert not page.evaluate('window.hasPendingNotes()')
        title.click()
        expanded(title, 800)
        loc('#home').click()
        cleared()
    assert 'export_file' not in commands and not (db.parent / 'exports').exists()
    assert not errors, errors
    print('PASS  Navigation, late replies, invalid PNG, read failure and no exports')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder, sync_playwright() as pw:
        chromium = pw.chromium.launch(executable_path=os.getenv('CHROMIUM'))
        try:
            test(chromium, Path(folder).resolve() / 'preview.sqlite3')
        finally:
            chromium.close()
