"""Drive the preview's file and text flows in Chromium with the real Rust/SQLite CLI."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
from playwright.sync_api import sync_playwright, expect

ROOT = Path(__file__).resolve().parents[1]
CLI = os.getenv('NOTES_CLI', str(ROOT / 'target/release/notes'))
shots = os.getenv('NOTES_TEST_SHOTS')
with tempfile.TemporaryDirectory() as d, sync_playwright() as p:
    db = Path(d) / 'test.sqlite3'
    video = Path(d) / 'sample.mp4'
    video.write_bytes(bytes(range(256))*2400)
    def request(command, payload):
        if command == 'export_file':
            args = ['export',str(payload['id'])]
            body = ''
        else:
            assert command in ('file_op','notes')
            args = ['file-request' if command=='file_op' else 'request']
            body = json.dumps(payload['request'])
        result = subprocess.run([CLI,'--db',str(db),'--actor','You','--json',*args],input=body,
                                capture_output=True,text=True,timeout=10)
        if result.returncode:
            raise RuntimeError(result.stderr)
        data = json.loads(result.stdout)
        return data['path'] if command=='export_file' else data
    browser=p.chromium.launch(executable_path=os.getenv('CHROMIUM'))
    page=browser.new_page(viewport={'width':1060,'height':760})
    page.set_default_timeout(5000)
    errors=[]
    page.on('pageerror',lambda problem:errors.append(str(problem)))
    page.expose_function('callRust',request)
    page.add_init_script("""window.__TAURI__={core:{invoke:async(cmd,args)=>{
      if (cmd==='file_op'&&args.request.op==='chunk'&&args.request.index===1&&window.hold){
        await new Promise(resolve=>window.release=()=>{window.release=null;window.hold=false;resolve()})
      }
      if (cmd==='file_op'&&args.request.op==='chunk'&&window.failChunk){
        window.failChunk=false
        throw Error('Interruption during import')
      }
      return window.callRust(cmd,args)
    }}}""")
    page.goto((ROOT / 'notes-desktop/ui/index.html').as_uri())
    loc=page.locator
    def snap(name):
        if shots: page.screenshot(path=str(Path(shots)/(name+'.png')))
    def choose():
        with page.expect_file_chooser() as chooser:
            loc('#pickFile').click()
        chooser.value.set_files(video)
        expect(loc('#fileConfirm')).to_be_visible()
    def open_note(n):
        loc('[data-id="%s"]' % n).click()
        expect(loc('#current')).to_be_visible()
    def start_slow():
        page.evaluate('window.hold=true')
        loc('#fileStart').click()
        page.wait_for_function('() => !!window.release')
    def drop(count=1):
        page.evaluate("""count=>{
          const dt=new DataTransfer()
          for(let i=0;i<count;i++)dt.items.add(new File(['demo'],'diagram.txt',{type:'text/plain'}))
          document.dispatchEvent(new DragEvent('drop',{bubbles:true,dataTransfer:dt,cancelable:true}))
        }""", count)
    def total():
        return request('notes',{'request':{'op':'stats'}})['total']
    try:
        expect(loc('.blank')).to_be_visible()
        loc('#write').fill('Jane Smith')
        loc('#write').press('Enter')
        open_note(1)
        loc('#write').fill('Sent contracts')
        choose()
        snap('confirm')
        loc('#fileBack').click()
        expect(loc('#write')).to_have_value('Sent contracts')
        assert total()==1
        choose()
        start_slow()
        expect(loc('[data-id="2"]')).to_contain_text('File pending')
        assert page.evaluate('window.hasPendingNotes()')
        expect(loc('#fileProgress')).to_be_visible()
        expect(loc('#write')).to_be_focused()
        loc('#write').press('Enter')
        expect(loc('[data-id="3"]')).to_contain_text('Sent contracts')
        snap('in-progress')
        loc('#fileCancel').click()
        page.evaluate('window.release()')
        expect(loc('#fileTransfer')).to_contain_text('cancelled')
        expect(loc('[data-id="2"]')).to_contain_text('File cancelled')
        expect(loc('.fileExport')).to_have_count(0)
        assert not page.evaluate('window.hasPendingNotes()')

        # A second selection creates another ordinary entry. Navigation never
        # changes its destination, and closing must wait for all writes.
        choose()
        start_slow()
        loc('#write').fill('Arrived')
        loc('#home').click()
        loc('#write').fill('Dishwasher repair')
        loc('#write').press('Enter')
        page.evaluate('() => { window.drained=false; window.drainNotes().then(()=>window.drained=true) }')
        expect(loc('[data-id="5"]')).to_be_visible()
        assert not page.evaluate('window.drained')
        page.evaluate('window.release()')
        page.wait_for_function('window.drained')
        expect(loc('#fileTransfer')).to_contain_text('File saved')
        expect(loc('#feed .row')).to_have_count(2)
        expect(loc('#feed')).not_to_contain_text('sample.mp4')
        open_note(1)
        expect(loc('#write')).to_have_value('Arrived')
        expect(loc('article')).to_have_count(3)
        expect(loc('[data-id="2"]')).to_contain_text('File cancelled')
        expect(loc('[data-id="4"] .fileExport')).to_be_enabled()
        loc('#fileDismiss').click()
        snap('complete')
        loc('[data-id="4"] .fileExport').click()
        expect(loc('#fileTransfer')).to_contain_text('Copy saved')
        assert (db.parent/'exports/note-00000004.mp4').read_bytes()==video.read_bytes()
        assert not page.evaluate('window.hasPendingNotes()')

        loc('#search').fill('sample.mp4')
        expect(loc('#feed .row')).to_have_count(2)
        expect(loc('#pickFile')).to_be_hidden()
        drop()
        expect(loc('#fileConfirm')).to_be_hidden()
        assert total()==5
        open_note(4)
        expect(loc('.hit .fileExport')).to_be_enabled()
        expect(loc('#current h1')).to_have_text('Jane Smith')
        loc('#home').click()

        # A dropped file at Home is itself a top-level note, with entries.
        page.set_viewport_size({'width':370,'height':800})
        drop(2)
        expect(loc('#fileTransfer')).to_contain_text('one file')
        expect(loc('#fileConfirm')).to_be_hidden()
        drop()
        expect(loc('#fileName')).to_have_text('diagram.txt')
        loc('#fileStart').click()
        expect(loc('#fileTransfer')).to_contain_text('File saved')
        open_note(6)
        expect(loc('#current h1')).to_have_text('diagram.txt')
        loc('#write').fill('Measured the kitchen')
        loc('#write').press('Enter')
        expect(loc('article .body')).to_have_text('Measured the kitchen')
        loc('#fileDismiss').click()
        expect(loc('#current .fileExport')).to_be_enabled()
        snap('root')
        assert page.evaluate('document.body.scrollWidth<=innerWidth')
        loc('#current .fileExport').click()
        expect(loc('#fileTransfer')).to_contain_text('Copy saved')
        assert (db.parent/'exports/note-00000006.txt').read_bytes()==b'demo'
        assert page.evaluate('document.body.scrollWidth<=innerWidth')

        # Interruption leaves a visible, non-exportable entry and no retry relation.
        page.evaluate('window.failChunk=true')
        choose()
        loc('#fileStart').click()
        expect(loc('#fileTransfer')).to_contain_text('Import interrupted')
        expect(loc('[data-id="8"]')).to_contain_text('File failed')
        expect(loc('[data-id="8"] button')).to_have_count(0)
        assert page.evaluate('window.hasPendingNotes()')
        loc('#fileDismiss').click()
        assert not page.evaluate('window.hasPendingNotes()')
        page.reload()
        open_note(6)
        expect(loc('[data-id="8"]')).to_contain_text('File failed')
        assert not errors, errors
        print('PASS  Files preview confirmation, capture during import, cancellation, close safety, search, drop, child and root exports, interruption')
    finally:
        snap('last')
        browser.close()
