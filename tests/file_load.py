"""Optional 64 MiB import with 1,200 concurrent text entries in a temporary notebook.
Run after a release build. Allow 300 MiB of free space for the notebook and export.
"""
import base64
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import subprocess
import tempfile
from threading import Barrier

ROOT = Path(__file__).resolve().parents[1]
BIN = ROOT if (ROOT/'notes-mcp').is_file() else ROOT/'target'/'release'
CHUNK, SIZE = 192*1024, 64*1024*1024


def exercise(db):
    cli = [BIN/'notes', '--db', db, '--json']
    def run(*args, body=None):
        return json.loads(subprocess.check_output(cli+list(args), text=True,
                          input=body, timeout=35))
    def file(op, **args):
        return run('file-request', body=json.dumps(dict(op=op, **args)))
    def chunk_at(i):
        length = min(CHUNK, SIZE-i*CHUNK)
        return (i.to_bytes(4, 'big') + bytes(range(256))*768)[:length]
    def append_chunk(i):
        data = base64.b64encode(chunk_at(i)).decode('ascii')
        return file('chunk', id=attachment, index=i, data=data)

    root = run('add', 'Jane Smith')['id']
    attachment = file('begin', name='Boundary sample.bin', size=SIZE, parent_id=root)['id']
    assert append_chunk(0)['received'] == CHUNK
    ready = Barrier(5, timeout=20)

    def writer(n):
        lines = [f'Writer {n} entry {i}' for i in range(300)]
        ready.wait()
        if n < 2:
            data = subprocess.check_output(cli+['capture','--parent',str(root)],
                      input='\n'.join(lines)+'\n', text=True, timeout=60)
            rows = [json.loads(row) for row in data.splitlines()]
        else:
            messages = [dict(jsonrpc='2.0', id=0, method='initialize',
                             params=dict(protocolVersion='2025-11-25')),
                        dict(jsonrpc='2.0',method='notifications/initialized')]
            messages += [dict(jsonrpc='2.0',id=i+1,method='tools/call',
                        params=dict(name='create_note',arguments=dict(text=t,parent_id=root)))
                        for i,t in enumerate(lines)]
            data = subprocess.check_output([BIN/'notes-mcp','--write','--db',db],
                    text=True, input=''.join(json.dumps(m)+'\n' for m in messages),timeout=60)
            rows = [json.loads(row)['result']['structuredContent'] for row in data.splitlines()[1:]]
        assert [r['text'] for r in rows] == lines
        assert all(r['parent_id']==root for r in rows)
        return [r['id'] for r in rows]

    with ThreadPoolExecutor(4) as pool:
        jobs = [pool.submit(writer,n) for n in range(4)]
        ready.wait()
        for i in range(1, (SIZE+CHUNK-1)//CHUNK):
            assert append_chunk(i)['received'] == min(SIZE, (i+1)*CHUNK)
        ids = sorted(v for job in jobs for v in job.result())
    assert ids == list(range(3,1203))
    assert file('finish', id=attachment)['status'] == 'complete'
    assert run('list')['total'] == 1
    actual=[]
    for offset in range(0, 1201, 500):
        actual.extend(run('show',str(root),'--limit','500','--offset',str(offset))['children'])
    assert [n['id'] for n in actual] == ids[::-1] + [attachment]
    assert actual[-1]['file_status']=='complete'
    with Path(run('export',str(attachment))['path']).open('rb') as out:
        for i in range((SIZE+CHUNK-1)//CHUNK):
            assert out.read(CHUNK) == chunk_at(i)
        assert not out.read(1)
    assert run('check')['ok']
    print('PASS  64 MiB export matched byte for byte, 1,200 entries from two CLI and two MCP writers, all under Jane')


if __name__ == '__main__':
    with tempfile.TemporaryDirectory() as folder:
        exercise(Path(folder)/'temp.sqlite3')
