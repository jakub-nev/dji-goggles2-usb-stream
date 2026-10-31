// capture-wire-v7.js — record the raw bytes the DJI app exchanges with the goggles over
// /dev/usb_accessory (the AOA link), both directions, from app start.
// Loaded by capture_wire.py, which saves what this script send()s. The hooks only observe:
// nothing the app reads or writes is changed.

'use strict';

const ACCESSORY = '/dev/usb_accessory';
const RECHECK_MS = 2000;   // re-read /proc/self/fd links this often, in case a close() was missed

const libc = Process.getModuleByName('libc.so');
const readlink = new NativeFunction(libc.getExportByName('readlink'), 'int', ['pointer', 'pointer', 'uint']);
const clockGettime = new NativeFunction(libc.getExportByName('clock_gettime'), 'int', ['int', 'pointer']);
const CLOCK_MONOTONIC = 1;
const PS = Process.pointerSize;

function nowUs() {
    const t = Memory.alloc(16);
    clockGettime(CLOCK_MONOTONIC, t);
    const sec = PS === 4 ? t.readU32() : t.readU64().toNumber();
    const nsec = PS === 4 ? t.add(4).readU32() : t.add(8).readU64().toNumber();
    return sec * 1e6 + Math.floor(nsec / 1000);
}

function event(msg) {
    send({ t: 'E', us: nowUs(), tid: Process.getCurrentThreadId(), msg: msg });
}

const fdKind = new Map();   // fd -> { acc: bool, at: ms }
const threadsSeen = new Set();

function isAccessory(fd) {
    const now = Date.now();
    let e = fdKind.get(fd);
    if (e === undefined || now - e.at > RECHECK_MS) {
        const buf = Memory.alloc(512);
        const n = readlink(Memory.allocUtf8String('/proc/self/fd/' + fd), buf, 511);
        const target = n > 0 ? buf.readUtf8String(n) : '';
        const acc = target === ACCESSORY;
        if (acc && !(e && e.acc)) event('fd ' + fd + ' is ' + target);
        e = { acc: acc, at: now };
        fdKind.set(fd, e);
    }
    return e.acc;
}

function noteThread(dir) {
    const tid = Process.getCurrentThreadId();
    if (threadsSeen.has(tid + dir)) return;
    threadsSeen.add(tid + dir);
    let name = '?';
    try { name = File.readAllText('/proc/self/task/' + tid + '/comm').trim(); } catch (e) {}
    event((dir === 'W' ? 'writer' : 'reader') + ' thread ' + tid + ' "' + name + '"');
}

function emit(dir, fd, data) {
    noteThread(dir);
    send({ t: dir, us: nowUs(), tid: Process.getCurrentThreadId(), fd: fd }, data);
}

function gather(iov, cnt, total) {
    const out = new Uint8Array(total);
    let off = 0;
    for (let i = 0; i < cnt && off < total; i++) {
        const v = iov.add(i * 2 * PS);
        const base = v.readPointer();
        const len = PS === 4 ? v.add(PS).readU32() : v.add(PS).readU64().toNumber();
        const take = Math.min(len, total - off);
        if (take > 0) out.set(new Uint8Array(base.readByteArray(take)), off);
        off += take;
    }
    return out.buffer;
}

function hookIo(name, dir, vectored) {
    const addr = libc.findExportByName(name);
    if (addr === null) return null;
    Interceptor.attach(addr, {
        onEnter(args) {
            const fd = args[0].toInt32();
            this.acc = fd >= 0 && isAccessory(fd);
            if (!this.acc) return;
            this.fd = fd;
            this.buf = args[1];
            this.cnt = args[2].toInt32();
        },
        onLeave(retval) {
            if (!this.acc) return;
            const n = retval.toInt32();
            if (n > 0) {
                emit(dir, this.fd, vectored ? gather(this.buf, this.cnt, n) : this.buf.readByteArray(n));
            } else {
                event(name + '(fd ' + this.fd + ') returned ' + n + (n < 0 ? ', errno ' + this.errno : ' (EOF)'));
            }
        },
    });
    return name;
}

function hookClose(name) {
    const addr = libc.findExportByName(name);
    if (addr === null) return null;
    Interceptor.attach(addr, {
        onEnter(args) {
            const fd = args[0].toInt32();
            const e = fdKind.get(fd);
            if (e && e.acc) event(name + '(fd ' + fd + ') on the accessory');
            fdKind.delete(fd);
        },
    });
    return name;
}

const hooked = [
    hookIo('read', 'R', false), hookIo('write', 'W', false),
    hookIo('readv', 'R', true), hookIo('writev', 'W', true),
    hookClose('close'), hookClose('android_fdsan_close_with_tag'),
].filter(x => x !== null);
event('hooks on ' + hooked.join(', ') + ' | pid ' + Process.id + ' ' + Process.arch);
