"use strict";
function fileStamp(status) {
    if (!status)
        return '';
    return status === 'complete' ? 'File · ' : 'File ' + status + ' · ';
}
function setupFiles(parent, refresh) {
    const op = (request) => window.__TAURI__.core.invoke('file_op', { request });
    const $ = (id) => document.getElementById(id);
    const capture = $('capture'), pick = $('pickFile'), input = $('fileInput');
    const dialog = $('fileConfirm'), panel = $('fileTransfer'), label = $('fileLabel');
    const cancel = $('fileCancel'), dismiss = $('fileDismiss'), meter = $('fileProgress');
    const chunk = 192 * 1024;
    let task, cancelled = false, error = false, selected = 0;
    function available() { return !capture.hidden && !task && !document.querySelector('dialog[open]'); }
    pick.onclick = () => {
        if (!available())
            return;
        selected = parent();
        input.click();
    };
    input.onchange = () => {
        const file = input.files?.[0];
        input.value = '';
        if (file && selected === parent() && available())
            confirmFile(file, selected);
    };
    document.addEventListener('dragover', e => {
        if (!e.dataTransfer?.types.includes('Files'))
            return;
        e.preventDefault();
        if (available())
            capture.classList.add('fileDrop');
    });
    document.addEventListener('dragleave', e => { if (!e.relatedTarget)
        capture.classList.remove('fileDrop'); });
    document.addEventListener('drop', e => {
        capture.classList.remove('fileDrop');
        const data = e.dataTransfer;
        if (!data?.types.includes('Files'))
            return;
        e.preventDefault();
        if (!available())
            return;
        if (data.files.length !== 1 || data.items[0]?.webkitGetAsEntry?.()?.isDirectory)
            return message('Drop one file at a time.');
        confirmFile(data.files[0], parent());
    });
    function confirmFile(file, destination) {
        if (file.size > 64 * 1024 * 1024)
            return message('Choose a file up to 64 MiB.');
        $('fileTitle').textContent = destination ? 'Add a file under this note?' : 'Add a new file note?';
        $('fileName').textContent = file.name;
        $('fileSize').textContent = file.size < 1024 ? file.size + (file.size === 1 ? ' byte' : ' bytes') :
            file.size < 1048576 ? (file.size / 1024).toFixed(1) + ' KiB' : (file.size / 1048576).toFixed(1) + ' MiB';
        $('fileStart').onclick = () => {
            dialog.close();
            $('write').focus({ preventScroll: true });
            run(() => upload(file, destination));
        };
        dialog.showModal();
    }
    dialog.onclose = () => { $('fileStart').onclick = null; };
    dismiss.onclick = () => { panel.hidden = true; error = false; };
    cancel.onclick = () => { cancelled = true; cancel.disabled = true; label.textContent = 'Cancelling import…'; };
    function message(text, failed = false) {
        error = failed;
        panel.classList.toggle('failed', failed);
        panel.hidden = dismiss.hidden = false;
        meter.hidden = cancel.hidden = true;
        label.textContent = text;
    }
    function run(work) {
        if (task)
            return;
        error = cancelled = panel.hidden = false;
        panel.classList.remove('failed');
        pick.disabled = dismiss.hidden = true;
        task = Promise.resolve().then(work).then(text => message(text), e => message(String(e), true)).finally(() => {
            task = undefined;
            pick.disabled = false;
            refresh();
        });
    }
    async function upload(file, destination) {
        label.textContent = 'Starting ' + file.name + '…';
        const { id } = await op({ op: 'begin', name: file.name, size: file.size, mime: file.type || 'application/octet-stream',
            parent_id: destination || undefined });
        try {
            cancel.hidden = cancel.disabled = meter.hidden = false;
            meter.max = file.size || 1;
            meter.value = 0;
            refresh(destination);
            for (let index = 0; index * chunk < file.size && !cancelled; index++) {
                const bytes = new Uint8Array(await file.slice(index * chunk, (index + 1) * chunk).arrayBuffer());
                if (cancelled)
                    break;
                let binary = '';
                for (let i = 0; i < bytes.length; i += 8192)
                    binary += String.fromCharCode(...bytes.subarray(i, i + 8192));
                meter.value = (await op({ op: 'chunk', id, index, data: btoa(binary) })).received;
                if (!cancelled)
                    label.textContent = Math.floor(100 * meter.position) + '% · ' + file.name;
            }
            cancel.hidden = true;
            if (cancelled) {
                await op({ op: 'stop', id, reason: 'cancelled' });
                return 'Import cancelled. The note remains.';
            }
            label.textContent = 'Verifying ' + file.name + '…';
            await op({ op: 'finish', id });
        }
        catch (e) {
            const state = await op({ op: 'status', id }).catch(() => null);
            if (state?.status === 'pending')
                await op({ op: 'stop', id, reason: 'failed' }).catch(() => { });
            if (state?.status !== 'complete')
                throw 'Import interrupted. Check note #' + id + '. ' + String(e);
        }
        return 'File saved · ' + file.name;
    }
    function exportButton(id) {
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'fileExport';
        button.textContent = 'Export copy';
        button.title = 'Verify and save a copy in the exports folder';
        button.disabled = !!task;
        button.onclick = () => run(async () => {
            label.textContent = 'Verifying copy…';
            const path = await window.__TAURI__.core.invoke('export_file', { id });
            return 'Copy saved to ' + path;
        });
        return button;
    }
    return { exportButton, get task() { return task; }, get error() { return error; } };
}
function imagePreview() {
    let active, loading = false;
    function release(item) {
        item.image?.removeAttribute('src');
        item.image = undefined;
        if (item.url)
            URL.revokeObjectURL(item.url);
        item.url = undefined;
    }
    function close() {
        if (!active)
            return false;
        const item = active;
        active = undefined;
        release(item);
        item.view.remove();
        item.button.setAttribute('aria-expanded', 'false');
        item.button.removeAttribute('aria-controls');
        return true;
    }
    window.addEventListener('pagehide', close);
    function mount(item, host, button) {
        item.button = button;
        button.setAttribute('aria-expanded', 'true');
        button.setAttribute('aria-controls', item.view.id);
        host.append(item.view);
    }
    async function load(item) {
        if (loading)
            return;
        loading = true;
        const { id, name, type, view } = item;
        try {
            const data = await window.__TAURI__.core.invoke('preview_image', { id });
            if (active !== item)
                return;
            const image = item.image = new Image();
            image.className = 'previewImage';
            image.alt = name;
            image.draggable = false;
            item.url = URL.createObjectURL(new Blob([new Uint8Array(data)], { type: 'image/' + type }));
            image.src = item.url;
            await image.decode();
            if (active !== item)
                return;
            view.replaceChildren(image);
        }
        catch (err) {
            if (active !== item)
                return;
            release(item);
            view.classList.add('previewError');
            view.textContent = typeof err === 'string' ? err : 'This image could not be displayed.';
        }
        finally {
            loading = false;
            if (active && active !== item)
                void load(active);
        }
        view.parentElement?.scrollIntoView({ block: 'nearest' });
    }
    function attach(id, name, label, host) {
        const ext = /\.(jpe?g|png|gif|webp|heic|heif)$/i.exec(name)?.[1].toLowerCase();
        if (!ext)
            return;
        const type = ext === 'jpg' || ext === 'heic' || ext === 'heif' ? 'jpeg' : ext;
        const button = document.createElement('button');
        button.type = 'button';
        button.className = 'previewToggle';
        button.setAttribute('aria-expanded', 'false');
        button.title = 'Show or hide image';
        button.append(...Array.from(label.childNodes));
        label.append(button);
        if (active?.id === id)
            mount(active, host, button);
        button.onclick = () => {
            const same = active?.id === id;
            close();
            if (same)
                return;
            const view = document.createElement('div');
            view.id = 'preview-' + id;
            view.className = 'imagePreview';
            view.setAttribute('role', 'status');
            view.textContent = 'Loading image…';
            const item = { id, name, type, button, view };
            active = item;
            mount(item, host, button);
            return load(item);
        };
    }
    return { attach, close, prune: () => { if (active && !active.button.isConnected)
            close(); } };
}
