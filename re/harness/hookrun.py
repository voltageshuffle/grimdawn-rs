"""Real-game harness runner over the gdhook winmm proxy (no cursor, no keyboard).

One Instance = one Wine prefix copy + one hook port + its own processes, so several can run at once.
Per save: install the save, select it in playmenu.cpn, launch, `start` (MainMenu pending state 10), wait until the
player is in the world, read `raw` (exact floats) and `sheet` (every value of the three sheet pages), `quit`.
Game windows are moved to the harness workspace and the focus goes back to the user's (config.py).

    from hookrun import run_batch
    run_batch(['R001', 'R002'], instances=2)
"""
import json, os, shutil, signal, socket, struct, subprocess, threading, time

import config

LAUNCHER = os.path.join(config.HERE, 'run_instance.sh')
DLL = os.path.join(config.HERE, 'gdhook/target/x86_64-pc-windows-msvc/release/winmm.dll')
DOCS = 'pfx/drive_c/users/steamuser/Documents/My Games/Grim Dawn'
FOCUS_LOCK = threading.Lock()  # one instance holds the window focus at a time (settle_focus)
# options.txt lines the harness needs: the window at the origin (the menu layout the start path assumes) and the
# world updating while unfocused.
OPTIONS = {'windowPosition': '0 0', 'inactiveUpdateRate': '60'}


def hypr(*args):
    return subprocess.run(['hyprctl', *args], capture_output=True, text=True).stdout


_SPEC_DIFF = None


def spec_difficulty(sid):
    """The difficulty a save is generated for (spec.txt `DIFF`, default Ultimate like the generator)."""
    global _SPEC_DIFF
    if _SPEC_DIFF is None:
        _SPEC_DIFF, cur = {}, None
        for line in open(config.SPEC):
            f = line.rstrip('\n').split('\t')
            if f[0] == 'SAVE':
                cur = f[1]
                _SPEC_DIFF[cur] = 2
            elif f[0] == 'DIFF' and cur:
                _SPEC_DIFF[cur] = int(f[1])
    return _SPEC_DIFF[sid]

class Instance:
    def __init__(self, idx):
        self.idx = idx
        base = config.base_prefix().rstrip('/')
        # A copy of the player's prefix, never the prefix itself: its saves and settings stay untouched.
        self.prefix = f'{base}-h{idx}'
        self.port = 47011 + idx
        self.docs = f'{self.prefix}/{DOCS}'
        self.crash_log = os.path.join(config.LOGS, f'crash_h{idx}.txt')
        self.proc = None
        if not os.path.isdir(self.prefix):
            shutil.copytree(base, self.prefix, symlinks=True)

    # -- processes of this prefix only ------------------------------------------------------------------------------
    def pids(self):
        out = []
        for p in os.listdir('/proc'):
            if not p.isdigit():
                continue
            try:
                env = open(f'/proc/{p}/environ', 'rb').read()
            except OSError:
                continue
            if f'STEAM_COMPAT_DATA_PATH={self.prefix}\0'.encode() in env or f'WINEPREFIX={self.prefix}/pfx\0'.encode() in env:
                out.append(int(p))
        return out

    def game_alive(self):
        for p in self.pids():
            try:
                cmd = open(f'/proc/{p}/cmdline', 'rb').read()
                stat = open(f'/proc/{p}/stat').read().split()[2]
            except OSError:
                continue
            if b'Grim Dawn.exe' in cmd and b'steam.exe' not in cmd and b'proton' not in cmd and stat != 'Z':
                return True
        return False

    def clean(self):
        """Stops every leftover process of this prefix (callers only do this once the game has exited or hung)."""
        for p in self.pids():
            try:
                os.kill(p, signal.SIGKILL)
            except OSError:
                pass
        subprocess.run([os.path.join(config.proton_dir(), 'files/bin/wineserver'), '-k'], env=dict(os.environ, WINEPREFIX=f'{self.prefix}/pfx'), capture_output=True)
        t0 = time.time()
        while self.pids() and time.time() - t0 < 10:
            time.sleep(0.5)

    # -- hook ---------------------------------------------------------------------------------------------------------
    def hook(self, cmd, timeout=20):
        s = socket.create_connection(('127.0.0.1', self.port), timeout=timeout)
        s.sendall((cmd + '\n').encode())
        buf = b''
        while not buf.endswith(b'\n'):
            c = s.recv(1 << 20)
            if not c:
                break
            buf += c
        s.close()
        return json.loads(buf)

    def wait_hook(self, limit=120):
        t0 = time.time()
        while time.time() - t0 < limit:
            try:
                return self.hook('ping', timeout=5)
            except OSError:
                time.sleep(0.5)
        raise RuntimeError('hook server never came up')

    def wait_world(self, limit=120):
        t0 = time.time()
        stable = None
        while time.time() - t0 < limit:
            st = self.hook('state', timeout=10)
            if st['player'] != '0x0' and st['region'] != '0x0':
                stable = stable or time.time()
                if time.time() - stable > 3:
                    return round(time.time() - t0, 1)
            else:
                stable = None
            time.sleep(0.25)
        raise RuntimeError('never reached the world')

    def place_window(self, limit=30):
        """Moves this instance's game window to the harness workspace (it spawns on the focused one), then focuses the
        user's workspace again."""
        t0 = time.time()
        while time.time() - t0 < limit:
            mine = set(self.pids())
            for c in json.loads(hypr('clients', '-j') or '[]'):
                if c.get('pid') in mine and c.get('class', '').lower() == 'grim dawn.exe':
                    if c['workspace']['id'] != config.GAME_WS:
                        hypr('dispatch', f'hl.dsp.focus({{ window = "address:{c["address"]}" }})')
                        hypr('dispatch', f'hl.dsp.window.move({{ workspace = {config.GAME_WS} }})')
                    hypr('dispatch', f'hl.dsp.focus({{ workspace = {config.USER_WS} }})')
                    return True
            time.sleep(0.5)
        return False

    def settle_focus(self, limit=20, gap=1.0, min_s=3.0):
        """Toggled skills (auras) are only cast by the input-driven player controller, which runs only while the game
        window has real focus (the hook's `GetForegroundWindow` answer keeps the world updating, not this controller).
        Focuses this instance's window (one instance at a time), polls the exact OA/DA until two reads `gap` apart
        agree, then returns to the user's workspace."""
        with FOCUS_LOCK:
            mine = set(self.pids())
            addr = next((c['address'] for c in json.loads(hypr('clients', '-j') or '[]')
                         if c.get('pid') in mine and c.get('class', '').lower() == 'grim dawn.exe'), None)
            if addr is None:
                return None
            t0 = time.time()
            try:
                hypr('dispatch', f'hl.dsp.focus({{ window = "address:{addr}" }})')
                last = None
                while time.time() - t0 < limit:
                    time.sleep(gap)
                    r = self.hook('raw')
                    cur = (r.get('oa'), r.get('da'), tuple(r.get('attr', ())))
                    if cur == last and time.time() - t0 >= min_s:
                        break
                    last = cur
            finally:
                hypr('dispatch', f'hl.dsp.focus({{ workspace = {config.USER_WS} }})')
            return round(time.time() - t0, 1)

    # -- save setup ---------------------------------------------------------------------------------------------------
    def install(self, out_dir, sid):
        main = f'{self.docs}/save/main'
        os.makedirs(main, exist_ok=True)
        for d in os.listdir(main):
            p = os.path.join(main, d)
            shutil.rmtree(p) if os.path.isdir(p) else os.remove(p)
        shutil.copytree(os.path.join(out_dir, '_' + sid), os.path.join(main, '_' + sid))
        self.patch_options()
        self.set_playmenu(sid, spec_difficulty(sid))

    def patch_options(self):
        p = f'{self.docs}/Settings/options.txt'
        lines = open(p, encoding='utf-8').read().splitlines() if os.path.exists(p) else []
        missing = dict(OPTIONS)
        for i, l in enumerate(lines):
            k = l.split('=', 1)[0].strip()
            if k in missing:
                lines[i] = f'{k:<26}= {missing.pop(k)}'
        lines += [f'{k:<26}= {v}' for k, v in missing.items()]
        os.makedirs(os.path.dirname(p), exist_ok=True)
        open(p, 'w', encoding='utf-8').write('\n'.join(lines) + '\n')

    def set_playmenu(self, name, difficulty):
        """playmenu.cpn (MainMenu::ReadPlayMenu): -1, version, 2 ints, player name (wide), game name (wide from v1),
        host name (wide from v2), level name (narrow), max players, level range, difficulty, challenge, mode, ...
        The game starts at this difficulty: clicking a character in the menu sets it, the hook start does not."""
        p = f'{self.docs}/save/playmenu.cpn'
        if not os.path.exists(p):
            raise SystemExit(f'{p} is missing: start any character once in the real game (docs/parity.md)')
        d = open(p, 'rb').read()
        assert struct.unpack_from('<i', d, 0)[0] == -1, 'unexpected playmenu header'
        ver = struct.unpack_from('<I', d, 4)[0]
        n = struct.unpack_from('<I', d, 16)[0]
        d = bytearray(d[:16] + struct.pack('<I', len(name)) + name.encode('utf-16le') + d[20 + 2 * n:])
        o = 20 + 2 * len(name)
        o += 4 + (2 if ver else 1) * struct.unpack_from('<I', d, o)[0]   # game name
        if ver >= 2:
            o += 4 + 2 * struct.unpack_from('<I', d, o)[0]               # host name
        o += 4 + struct.unpack_from('<I', d, o)[0]                       # level name
        o += 8                                                           # max players, level range
        struct.pack_into('<I', d, o, difficulty)
        open(p, 'wb').write(bytes(d))

    def launch(self):
        os.makedirs(config.LOGS, exist_ok=True)
        log = open(os.path.join(config.LOGS, f'game_h{self.idx}.log'), 'w')
        # The hook writes a fault report here (a Wine path to the same file).
        env = dict(os.environ, GDHOOK_CRASH_LOG='Z:' + self.crash_log.replace('/', '\\'))
        self.proc = subprocess.Popen([LAUNCHER, self.prefix, str(self.port)], stdin=subprocess.DEVNULL, stdout=log,
                                     stderr=subprocess.STDOUT, start_new_session=True, env=env)

    # -- one save -----------------------------------------------------------------------------------------------------
    def run(self, out_dir, sid):
        res = {'sid': sid, 'instance': self.idx}
        t0 = time.time()
        if self.game_alive():
            raise RuntimeError(f'instance {self.idx}: a game is already running in {self.prefix}')
        self.clean()
        self.install(out_dir, sid)
        try:
            self.launch()
            self.wait_hook()
            res['window_placed'] = self.place_window()
            time.sleep(3)
            res['start'] = self.hook('start')
            if not res['start'].get('ok'):
                raise RuntimeError(res['start'])
            res['world_s'] = self.wait_world()
            res['hold'] = self.hook('clearhold').get('was_held')
            res['focus_s'] = self.settle_focus()
            res['raw'] = self.hook('raw')
            res['sheet'] = self.hook('sheet')
        except Exception as e:
            res['error'] = repr(e)
        finally:
            try:
                self.hook('quit', timeout=10)
            except Exception:
                pass
            t1 = time.time()
            while self.game_alive() and time.time() - t1 < 30:
                time.sleep(0.5)
            if os.path.exists(self.crash_log) and os.path.getmtime(self.crash_log) > t0:
                res['crash'] = open(self.crash_log).read()
            self.clean()
            hypr('dispatch', f'hl.dsp.focus({{ workspace = {config.USER_WS} }})')
        res['total_s'] = round(time.time() - t0, 1)
        return res


def run_batch(ids, out_dir=config.OUT, result_dir=config.REAL, instances=1):
    """Reads every save `ids` of `out_dir` in the real game into `result_dir/<id>.json`. The hook DLL is put next to
    `Grim Dawn.exe` for the batch (it does nothing unless `GDHOOK_PORT` is set) and removed afterwards."""
    if not os.path.exists(DLL):
        raise SystemExit(f'{DLL} is missing: build re/harness/gdhook first (docs/parity.md)')
    os.makedirs(result_dir, exist_ok=True)
    os.makedirs(config.LOGS, exist_ok=True)
    installed = os.path.join(config.game_dir(), 'winmm.dll')
    shutil.copyfile(DLL, installed)
    pool = [Instance(i) for i in range(instances)]
    queue = list(ids)
    lock = threading.Lock()
    lf = open(os.path.join(config.LOGS, 'hookrun.log'), 'a')
    done = {}

    def worker(inst):
        while True:
            with lock:
                if not queue:
                    return
                sid = queue.pop(0)
            r = inst.run(out_dir, sid)
            if 'sheet' not in r and not r.get('crash'):
                r = inst.run(out_dir, sid)   # start-up timeouts are transient
                r['retried'] = True
            json.dump(r, open(f'{result_dir}/{sid}.json', 'w'))
            with lock:
                done[sid] = r
                lf.write(f"{time.strftime('%H:%M:%S')} h{inst.idx} {sid} {r['total_s']}s "
                         f"{'ok' if 'sheet' in r else r.get('error')}{' CRASH' if r.get('crash') else ''}\n")
                lf.flush()
                print(f"{sid}: {'ok' if 'sheet' in r else r.get('error')}", flush=True)

    try:
        threads = [threading.Thread(target=worker, args=(inst,)) for inst in pool]
        for t in threads:
            t.start()
            time.sleep(5)   # stagger start-up
        for t in threads:
            t.join()
    finally:
        os.remove(installed)
        hypr('dispatch', f'hl.dsp.focus({{ workspace = {config.USER_WS} }})')
    return done


if __name__ == '__main__':
    import argparse
    ap = argparse.ArgumentParser(description='Reads generated saves in the real game (docs/parity.md).')
    ap.add_argument('ids', nargs='*', help='save ids (default: every save in the out dir)')
    ap.add_argument('--instances', type=int, default=2, help='games run side by side (default 2)')
    ap.add_argument('--out', default=config.OUT, help='generated saves and our sheets (real_saves::generate)')
    ap.add_argument('--real', default=config.REAL, help='where the readings go')
    a = ap.parse_args()
    ids = a.ids or sorted(d[1:] for d in os.listdir(a.out) if d.startswith('_'))
    done = run_batch(ids, a.out, a.real, a.instances)
    failed = sorted(k for k, v in done.items() if 'sheet' not in v)
    print(f'{len(done) - len(failed)} read, {len(failed)} failed{": " + " ".join(failed) if failed else ""}')
