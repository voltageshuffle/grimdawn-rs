//! gdhook: the real-game harness DLL for Grim Dawn 1.3.1.2 (GOG build); docs/parity.md. Every address below is an
//! RVA of that build: a new game version needs them found again (docs/parity.md, "A new game version").
//!
//! Built as `winmm.dll` and dropped next to `Grim Dawn.exe`; the game loads it itself with
//! `WINEDLLOVERRIDES=winmm=n,b`. It implements the only three winmm functions the game imports (timeGetTime,
//! timeBeginPeriod, timeEndPeriod). Without `GDHOOK_PORT` in the environment it does nothing else. With it, the
//! first timeGetTime call (game start-up, after Engine.dll / Game.dll are mapped, before the frame loop) installs the
//! hooks and starts the command server. Listens on 127.0.0.1:$GDHOOK_PORT (default 47011) for line commands and runs each
//! one on the game's main thread from a hook on `Engine::Render` or `GameEngine::Update`. `GetForegroundWindow`
//! (Engine.dll's and the exe's imports) answers the game's own window, so the world keeps updating while the window
//! is not focused; the player controller that casts toggled skills still needs real window focus (`hookrun.py`
//! `settle_focus`).
//!
//! Commands (one line each, one JSON line back), run on the game's main thread:
//!   ping        module bases
//!   state       main menu state, main player and its region (cheap: polled while a save loads)
//!   start       the main menu's pending state 10, as its Start button: starts the character `playmenu.cpn` selects,
//!               at the difficulty it holds (the runner writes both)
//!   clearhold   `CharacterBio::ClearRestorationHold` on the main player: after a load the cached attributes keep the
//!               load-time snapshot until the hold is released
//!   raw         exact floats: `Character::GetTotalCharAttribute` 0-5 (index 1-5: physique, cunning, spirit, life,
//!               energy), OA, DA
//!   sheet       two refreshes of `CharacterWindow::UpdatePage1/2/3`, then the three pages' texts (Critical Damage
//!               shows the previous refresh's total, hence the first one)
//!   quit        exits the game
#![no_std]
#![allow(static_mut_refs, clippy::missing_safety_doc)]

use core::ffi::c_void;
use core::ptr::{null, null_mut};
use core::sync::atomic::{AtomicU32, Ordering};

type H = *mut c_void;

#[repr(C)]
struct Mbi {
    base: u64,
    alloc_base: u64,
    alloc_protect: u32,
    partition: u16,
    _p0: u16,
    size: u64,
    state: u32,
    protect: u32,
    kind: u32,
    _p1: u32,
}

#[repr(C)]
struct SockAddrIn {
    family: u16,
    port: u16,
    addr: u32,
    zero: [u8; 8],
}

#[link(name = "kernel32", kind = "raw-dylib")]
unsafe extern "system" {
    fn CreateThread(
        sa: *mut c_void,
        stack: usize,
        f: unsafe extern "system" fn(*mut c_void) -> u32,
        p: *mut c_void,
        flags: u32,
        id: *mut u32,
    ) -> H;
    fn VirtualProtect(a: *mut c_void, n: usize, prot: u32, old: *mut u32) -> i32;
    fn VirtualAlloc(a: *mut c_void, n: usize, kind: u32, prot: u32) -> *mut u8;
    fn VirtualQuery(a: *const c_void, m: *mut Mbi, n: usize) -> usize;
    fn GetModuleHandleW(name: *const u16) -> usize;
    fn CreateEventW(sa: *mut c_void, manual: i32, initial: i32, name: *const u16) -> H;
    fn SetEvent(h: H) -> i32;
    fn WaitForSingleObject(h: H, ms: u32) -> u32;
    fn FlushInstructionCache(p: H, a: *const c_void, n: usize) -> i32;
    fn GetCurrentProcess() -> H;
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32;
    fn GetTickCount() -> u32;
    fn AddVectoredExceptionHandler(
        first: u32,
        f: unsafe extern "system" fn(*mut *mut u8) -> i32,
    ) -> H;
    fn CreateFileA(
        name: *const u8,
        access: u32,
        share: u32,
        sa: *mut c_void,
        disp: u32,
        flags: u32,
        tmpl: H,
    ) -> H;
    fn WriteFile(h: H, buf: *const u8, len: u32, written: *mut u32, ov: *mut c_void) -> i32;
    fn CloseHandle(h: H) -> i32;
    fn GetCurrentProcessId() -> u32;
}

#[link(name = "user32", kind = "raw-dylib")]
unsafe extern "system" {
    fn PostQuitMessage(code: i32);
    fn EnumWindows(f: unsafe extern "system" fn(usize, isize) -> i32, l: isize) -> i32;
    fn GetWindowThreadProcessId(w: usize, pid: *mut u32) -> u32;
    fn IsWindowVisible(w: usize) -> i32;
}

#[link(name = "ws2_32", kind = "raw-dylib")]
unsafe extern "system" {
    fn WSAStartup(version: u16, data: *mut u8) -> i32;
    fn socket(af: i32, kind: i32, proto: i32) -> usize;
    fn bind(s: usize, a: *const SockAddrIn, n: i32) -> i32;
    fn listen(s: usize, n: i32) -> i32;
    fn accept(s: usize, a: *mut c_void, n: *mut i32) -> usize;
    fn recv(s: usize, b: *mut u8, n: i32, flags: i32) -> i32;
    fn send(s: usize, b: *const u8, n: i32, flags: i32) -> i32;
    fn closesocket(s: usize) -> i32;
    fn setsockopt(s: usize, level: i32, opt: i32, v: *const u8, n: i32) -> i32;
}

// rustc lowers struct copies / zeroing to these; msvcrt.dll provides them (no CRT is linked, so declaring them is
// the point: the lint expects the runtime to provide them).
#[allow(suspicious_runtime_symbol_definitions)]
#[link(name = "msvcrt", kind = "raw-dylib")]
unsafe extern "C" {
    pub fn memcpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8;
    pub fn memset(d: *mut u8, c: i32, n: usize) -> *mut u8;
    pub fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32;
    pub fn memmove(d: *mut u8, s: *const u8, n: usize) -> *mut u8;
}

#[unsafe(no_mangle)]
pub static _fltused: i32 = 0;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {}
}

// ---- Addresses in the 1.3.1.2 GOG build (RVA = VA - image base 0x140000000 / 0x180000000) ----
const RVA_ENGINE_RENDER: usize = 0x751e0; // Engine.dll  GAME::Engine::Render
const RVA_UPDATE_PAGE: [usize; 3] = [0x139840, 0x148d30, 0x1585a0]; // Grim Dawn.exe CharacterWindow::UpdatePage1/2/3
const RVA_TOTAL_CHAR_ATTRIBUTE: usize = 0x69550; // Game.dll GAME::Character::GetTotalCharAttribute(CharAttributeType)
const RVA_DESIGNER_OA: usize = 0x68600; // Game.dll GAME::Character::DesignerCalculateOffensiveAbility(float)
const RVA_DESIGNER_DA: usize = 0x68610; // Game.dll GAME::Character::DesignerCalculateDefensiveAbility(float)
const RVA_G_GAME_ENGINE: usize = 0xa64288; // Game.dll GAME::gGameEngine (GameEngine*)
const RVA_GET_MAIN_PLAYER: usize = 0x2e9f80; // Game.dll GAME::GameEngine::GetMainPlayer
const RVA_GET_CHARACTER_BIO: usize = 0x6e2e0; // Game.dll GAME::Character::GetCharacterBio
const RVA_CLEAR_RESTORATION_HOLD: usize = 0x8aa30; // Game.dll GAME::CharacterBio::ClearRestorationHold
const BIO_RESTORATION_HOLD: usize = 8; // CharacterBio byte: set by RestoreCurrentBioStats on load, blocks CharacterBio::Update
const RVA_ENTITY_GET_REGION: usize = 0x7def0; // Engine.dll GAME::Entity::GetRegion
const RVA_READ_PLAY_MENU: usize = 0xba5f0; // Grim Dawn.exe MainMenu::ReadPlayMenu(playMenu): restores the selection
/// Stolen prologue of ReadPlayMenu: push rbp/rbx/rsi/rdi/r12/r13/r14/r15 (13 bytes).
const READ_PLAY_MENU_STOLEN: usize = 13;
/// MainMenu::SetState: pending state (+600), current state (+608); 10 = start the selected character.
const MENU_PENDING_STATE: usize = 600;
const MENU_CURRENT_STATE: usize = 608;
const MENU_STATE_START_GAME: u32 = 10;
/// Bytes of each page object scanned for row text (UpdatePage1 writes up to +10984).
const PAGE_TEXT_BYTES: usize = 0x10000;
/// The three stat page classes: their virtual Update(dt) (slot 9) is CharacterWindow::UpdatePage1/2/3.
const RVA_VT_PAGE: [usize; 3] = [0x310600, 0x310bf0, 0x310c98];
const ENGINE_DLL: [u16; 11] = wide(b"Engine.dll\0");
const GAME_DLL: [u16; 9] = wide(b"Game.dll\0");

/// A NUL-terminated ASCII string as UTF-16 (for `GetModuleHandleW`).
const fn wide<const N: usize>(s: &[u8; N]) -> [u16; N] {
    let mut w = [0u16; N];
    let mut i = 0;
    while i < N {
        w[i] = s[i] as u16;
        i += 1;
    }
    w
}
const RVA_GAME_UPDATE: usize = 0x2d3970; // Game.dll GAME::GameEngine::Update(int)
/// Stolen prologue of GameEngine::Update: mov [rsp+10h],edx; push rbp/rsi/rdi/r12/r13/r14 (13 bytes, no RIP use).
const GAME_UPDATE_STOLEN: usize = 13;
/// Stolen prologue of Engine::Render: push rbx; sub rsp,30h; mov rbx,rcx; lea rcx,[rsp+48h] (14 bytes, no RIP use).
const RENDER_STOLEN: usize = 14;

// ---- State shared between the server thread and the main thread ----
static PENDING: AtomicU32 = AtomicU32::new(0);
static mut DONE: H = null_mut();
static mut CMD: [u8; 4096] = [0; 4096];
static mut CMD_LEN: usize = 0;
/// `GDHOOK_CRASH_LOG` (a Windows path, NUL-terminated; empty: no fault report is written).
static mut CRASH_PATH: [u8; 520] = [0; 520];
static mut OUT: *mut u8 = null_mut();
const OUT_CAP: usize = 32 << 20;
static mut OUT_LEN: usize = 0;
static mut EXE: usize = 0;
static mut ENGINE: usize = 0;
static mut GAME: usize = 0;
static mut RENDER_TRAMP: usize = 0;
static mut GAME_UPDATE_TRAMP: usize = 0;
/// 1: the pending command may run on any hooked thread; 2: only on the game thread (GameEngine::Update).
static mut CMD_KIND: u32 = 1;
/// Render frames since GameEngine::Update last ran (it stops at the main menu).
static mut FRAMES_WITHOUT_GAME_UPDATE: u32 = 0;
/// Set while a command runs on a game thread, so the exception logger only reports faults we caused.
static mut IN_CMD: bool = false;
static mut PLAY_MENU: usize = 0;
static mut READ_PLAY_MENU_TRAMP: usize = 0;

// ---- Output buffer (JSON writer) ----
fn out_bytes(b: &[u8]) {
    unsafe {
        let n = b.len().min(OUT_CAP - OUT_LEN);
        memcpy(OUT.add(OUT_LEN), b.as_ptr(), n);
        OUT_LEN += n;
    }
}
fn out_hex(mut v: u64) {
    let mut buf = [0u8; 18];
    let mut i = 18;
    loop {
        i -= 1;
        let d = (v & 15) as u8;
        buf[i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    i -= 2;
    buf[i] = b'0';
    buf[i + 1] = b'x';
    out_bytes(&buf[i..]);
}
fn out_dec(mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = 20;
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out_bytes(&buf[i..]);
}
/// Writes a JSON string from a NUL-terminated UTF-16 string.
unsafe fn out_wstr(p: *const u16) {
    out_bytes(b"\"");
    if !p.is_null() {
        let mut i = 0;
        while i < 4096 {
            let mut c = unsafe { *p.add(i) } as u32;
            if c == 0 {
                break;
            }
            i += 1;
            if (0xd800..0xdc00).contains(&c) {
                let lo = unsafe { *p.add(i) } as u32;
                if (0xdc00..0xe000).contains(&lo) {
                    c = 0x10000 + ((c - 0xd800) << 10) + (lo - 0xdc00);
                    i += 1;
                }
            }
            match c {
                0x22 => out_bytes(b"\\\""),
                0x5c => out_bytes(b"\\\\"),
                0..=0x1f => {
                    let h = b"0123456789abcdef";
                    out_bytes(&[
                        b'\\',
                        b'u',
                        b'0',
                        b'0',
                        h[(c >> 4) as usize],
                        h[(c & 15) as usize],
                    ]);
                }
                0x20..=0x7f => out_bytes(&[c as u8]),
                0x80..=0x7ff => out_bytes(&[0xc0 | (c >> 6) as u8, 0x80 | (c & 0x3f) as u8]),
                0x800..=0xffff => out_bytes(&[
                    0xe0 | (c >> 12) as u8,
                    0x80 | ((c >> 6) & 0x3f) as u8,
                    0x80 | (c & 0x3f) as u8,
                ]),
                _ => out_bytes(&[
                    0xf0 | (c >> 18) as u8,
                    0x80 | ((c >> 12) & 0x3f) as u8,
                    0x80 | ((c >> 6) & 0x3f) as u8,
                    0x80 | (c & 0x3f) as u8,
                ]),
            }
        }
    }
    out_bytes(b"\"");
}

// ---- Hooking ----
unsafe fn write_code(at: usize, bytes: &[u8]) {
    let mut old = 0u32;
    unsafe {
        VirtualProtect(at as *mut c_void, bytes.len(), 0x40, &mut old);
        // Hot-patch: park callers on a 2-byte self-jump while the rest is written, then release.
        if bytes.len() > 2 {
            core::ptr::write_volatile(at as *mut u16, 0xfeeb);
            memcpy((at + 2) as *mut u8, bytes.as_ptr().add(2), bytes.len() - 2);
            core::ptr::write_volatile(at as *mut u16, u16::from_le_bytes([bytes[0], bytes[1]]));
        } else {
            memcpy(at as *mut u8, bytes.as_ptr(), bytes.len());
        }
        VirtualProtect(at as *mut c_void, bytes.len(), old, &mut old);
        FlushInstructionCache(GetCurrentProcess(), at as *const c_void, bytes.len());
    }
}
/// `mov rax, imm64; jmp rax` (12 bytes; rax is volatile and carries no argument at a function entry).
fn abs_jmp(to: usize) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[0] = 0x48;
    b[1] = 0xb8;
    b[2..10].copy_from_slice(&(to as u64).to_le_bytes());
    b[10] = 0xff;
    b[11] = 0xe0;
    b
}
/// Copies `stolen` bytes of `target` to a fresh executable block followed by a jump back past them.
unsafe fn trampoline(target: usize, stolen: usize) -> usize {
    unsafe {
        let t = VirtualAlloc(null_mut(), 64, 0x3000, 0x40);
        memcpy(t, target as *const u8, stolen);
        // jmp qword ptr [rip+0]; dq target+stolen: returns without touching any register (the stolen prologue may
        // have set one, e.g. UpdatePage's `mov rax, rsp` frame base).
        let mut j = [0u8; 14];
        j[0] = 0xff;
        j[1] = 0x25;
        j[6..14].copy_from_slice(&((target + stolen) as u64).to_le_bytes());
        memcpy(t.add(stolen), j.as_ptr(), 14);
        t as usize
    }
}

type RenderFn = unsafe extern "system" fn(*mut c_void);
type UpdatePageFn = unsafe extern "system" fn(usize, u32);

unsafe extern "system" fn read_play_menu_hook(this: usize) -> usize {
    unsafe {
        PLAY_MENU = this;
        let f: unsafe extern "system" fn(usize) -> usize =
            core::mem::transmute(READ_PLAY_MENU_TRAMP);
        f(this)
    }
}

unsafe fn pump(game_thread: bool) {
    unsafe {
        if PENDING.load(Ordering::Acquire) == 1 && (game_thread || CMD_KIND == 1) {
            IN_CMD = true;
            run_command();
            IN_CMD = false;
            PENDING.store(0, Ordering::Release);
            SetEvent(DONE);
        }
    }
}

type GameUpdateFn = unsafe extern "system" fn(*mut c_void, i32);
unsafe extern "system" fn game_update_hook(this: *mut c_void, dt: i32) {
    unsafe {
        FRAMES_WITHOUT_GAME_UPDATE = 0;
        pump(true);
        let f: GameUpdateFn = core::mem::transmute(GAME_UPDATE_TRAMP);
        f(this, dt);
    }
}

unsafe extern "system" fn render_hook(this: *mut c_void) {
    unsafe {
        // Both hooks run on the same thread; when the game update is idle (main menu), render runs every command.
        if FRAMES_WITHOUT_GAME_UPDATE < 30 {
            FRAMES_WITHOUT_GAME_UPDATE += 1;
        }
        pump(FRAMES_WITHOUT_GAME_UPDATE >= 30);
        let f: RenderFn = core::mem::transmute(RENDER_TRAMP);
        f(this);
    }
}

// ---- Crash log: first-chance exceptions raised while one of our commands runs ----
static mut LOGBUF: [u8; 8192] = [0; 8192];
static mut LOGLEN: usize = 0;
fn log_bytes(b: &[u8]) {
    unsafe {
        let n = b.len().min(LOGBUF.len() - LOGLEN);
        LOGBUF[LOGLEN..LOGLEN + n].copy_from_slice(&b[..n]);
        LOGLEN += n;
    }
}
fn log_hex(v: u64) {
    let mut buf = [0u8; 18];
    let mut i = 18;
    let mut v = v;
    loop {
        i -= 1;
        let d = (v & 15) as u8;
        buf[i] = if d < 10 { b'0' + d } else { b'a' + d - 10 };
        v >>= 4;
        if v == 0 {
            break;
        }
    }
    i -= 2;
    buf[i] = b'0';
    buf[i + 1] = b'x';
    log_bytes(&buf[i..]);
}
/// Writes `addr` as module+offset for the three game modules (else absolute).
fn log_addr(a: u64) {
    unsafe {
        let mods: [(usize, &[u8]); 3] = [(EXE, b"exe"), (ENGINE, b"engine"), (GAME, b"game")];
        let mut best: (usize, &[u8]) = (0, b"");
        for (b, n) in mods {
            if b != 0 && a as usize >= b && (a as usize - b) < 0x0100_0000 && b > best.0 {
                best = (b, n);
            }
        }
        if best.0 != 0 {
            log_bytes(best.1);
            log_bytes(b"+");
            log_hex(a - best.0 as u64);
        } else {
            log_hex(a);
        }
    }
}
unsafe extern "system" fn veh(ep: *mut *mut u8) -> i32 {
    unsafe {
        if !IN_CMD {
            return 0;
        }
        let rec = *ep;
        let ctx = *ep.add(1);
        let code = *(rec as *const u32);
        if code == 0x406d1388 || code < 0x80000000 {
            return 0; // thread naming / informational
        }
        LOGLEN = 0;
        log_bytes(b"exception ");
        log_hex(code as u64);
        log_bytes(b" at ");
        log_addr(*(rec.add(16) as *const u64));
        log_bytes(b" info ");
        log_hex(*(rec.add(32) as *const u64));
        log_bytes(b" ");
        log_hex(*(rec.add(40) as *const u64));
        log_bytes(b"\ncmd ");
        log_bytes(&CMD[..CMD_LEN]);
        let names: [&[u8]; 16] = [
            b"rax", b"rcx", b"rdx", b"rbx", b"rsp", b"rbp", b"rsi", b"rdi", b"r8", b"r9", b"r10",
            b"r11", b"r12", b"r13", b"r14", b"r15",
        ];
        for (i, n) in names.iter().enumerate() {
            log_bytes(b"\n");
            log_bytes(n);
            log_bytes(b" ");
            log_hex(*(ctx.add(0x78 + i * 8) as *const u64));
        }
        log_bytes(b"\nstack:");
        let rsp = *(ctx.add(0x98) as *const u64) as usize;
        let mut k = 0;
        let mut seen = 0;
        while k < 0x1000 && seen < 32 {
            let v = *((rsp + k) as *const u64);
            let a = v as usize;
            let mut hit = false;
            for b in [EXE, ENGINE, GAME] {
                if b != 0 && a >= b && a - b < 0x0100_0000 {
                    hit = true;
                }
            }
            if hit {
                log_bytes(b"\n  ");
                log_addr(v);
                seen += 1;
            }
            k += 8;
        }
        log_bytes(b"\n");
        let path = &raw const CRASH_PATH;
        let h = if (*path)[0] == 0 {
            -1isize as H
        } else {
            CreateFileA(
                (*path).as_ptr(),
                0x40000000,
                1,
                null_mut(),
                2,
                0x80,
                null_mut(),
            )
        };
        if h as isize != -1 {
            let mut w = 0u32;
            WriteFile(h, LOGBUF.as_ptr(), LOGLEN as u32, &mut w, null_mut());
            CloseHandle(h);
        }
        0
    }
}

// ---- Commands (main thread) ----
fn cmd_is(name: &[u8]) -> bool {
    unsafe {
        let c = &CMD[..CMD_LEN];
        c.len() >= name.len()
            && &c[..name.len()] == name
            && (c.len() == name.len() || c[name.len()] == b' ')
    }
}

/// Collects up to `out.len()` objects whose first qword is `vt` (committed private read-write memory).
unsafe fn find_by_vtable(vt: usize, out: &mut [usize]) -> usize {
    unsafe {
        let mut n = 0;
        let mut addr: usize = 0x10000;
        let mut m: Mbi = core::mem::zeroed();
        while addr < 0x7fff_ffff_0000 && n < out.len() {
            if VirtualQuery(addr as *const c_void, &mut m, core::mem::size_of::<Mbi>()) == 0 {
                break;
            }
            let base = m.base as usize;
            let size = m.size as usize;
            // Committed read-write heap (MEM_PRIVATE) or writable image data (MEM_IMAGE .data, RW / write-copy).
            let rw = m.protect == 0x04 || (m.kind == 0x1000000 && m.protect == 0x08);
            if m.state == 0x1000 && (m.kind == 0x20000 || m.kind == 0x1000000) && rw {
                let mut p = base;
                while p + 8 <= base + size && n < out.len() {
                    if *(p as *const usize) == vt {
                        out[n] = p;
                        n += 1;
                    }
                    p += 8;
                }
            }
            addr = base + size;
        }
        n
    }
}

static mut FOUND_HWND: usize = 0;

/// Our `GetForegroundWindow`: the game's own window, so the world keeps updating while the window is not focused.
unsafe extern "system" fn fake_foreground() -> usize {
    unsafe {
        if FOUND_HWND == 0 {
            EnumWindows(find_own_window, 0);
        }
        FOUND_HWND
    }
}

/// Points `module`'s import of `name` (any DLL) at `f`.
unsafe fn patch_iat(module: usize, name: &[u8], f: usize) -> bool {
    unsafe {
        let pe = module + *((module + 0x3c) as *const u32) as usize;
        let imp_rva = *((pe + 24 + 120) as *const u32) as usize;
        if imp_rva == 0 {
            return false;
        }
        let mut d = module + imp_rva;
        let mut hit = false;
        while *((d + 12) as *const u32) != 0 {
            let ilt = *(d as *const u32) as usize;
            let iat = *((d + 16) as *const u32) as usize;
            let mut i = 0usize;
            loop {
                let e = *((module + if ilt != 0 { ilt } else { iat } + i * 8) as *const u64);
                if e == 0 {
                    break;
                }
                if e >> 63 == 0 {
                    let n = (module + (e as usize & 0x7fff_ffff) + 2) as *const u8;
                    let mut k = 0usize;
                    while k < name.len() && *n.add(k) == name[k] {
                        k += 1;
                    }
                    if k == name.len() && *n.add(k) == 0 {
                        let slot = module + iat + i * 8;
                        let mut old = 0u32;
                        VirtualProtect(slot as *mut c_void, 8, 0x04, &mut old);
                        *(slot as *mut usize) = f;
                        VirtualProtect(slot as *mut c_void, 8, old, &mut old);
                        hit = true;
                    }
                }
                i += 1;
            }
            d += 20;
        }
        hit
    }
}

unsafe extern "system" fn find_own_window(w: usize, _l: isize) -> i32 {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(w, &mut pid);
        if pid == GetCurrentProcessId() && IsWindowVisible(w) != 0 {
            FOUND_HWND = w;
            return 0;
        }
        1
    }
}

/// True if `[p, p+n)` lies in committed readable memory.
unsafe fn readable(p: usize, n: usize) -> bool {
    unsafe {
        let mut m: Mbi = core::mem::zeroed();
        if VirtualQuery(p as *const c_void, &mut m, core::mem::size_of::<Mbi>()) == 0 {
            return false;
        }
        let ok = m.state == 0x1000 && (m.protect & 0x66) != 0 && (m.protect & 0x100) == 0; // R / RW / RX / RWX, no guard
        ok && p + n <= (m.base + m.size) as usize
    }
}

/// Appends every MSVC std::wstring of `[base, base+len)` (8-aligned: buf[8] or ptr / size / capacity) as
/// `[page,offset,"text"]` entries.
unsafe fn page_text(page: usize, base: usize, len: usize, first: &mut bool) {
    unsafe {
        let mut off = 0usize;
        let mut ok_until = 0usize;
        while off + 32 <= len {
            if base + off + 32 > ok_until {
                // Stop at the first unreadable 4 KiB block past the page object.
                let blk = (base + off) & !0xfff;
                if !readable(blk, 0x1000) || !readable(base + off, 32) {
                    return;
                }
                ok_until = blk + 0x1000;
            }
            let q = (base + off) as *const usize;
            let size = *q.add(2);
            let cap = *q.add(3);
            if cap >= 7 && cap < 32768 && size <= cap && size < 4096 && size > 0 {
                let chars: usize = if cap == 7 { base + off } else { *q };
                if chars >= 0x10000 && (cap == 7 || readable(chars, (size + 1) * 2)) {
                    let c = chars as *const u16;
                    let mut ok = *c.add(size) == 0;
                    for i in 0..size {
                        let ch = *c.add(i);
                        if ch < 0x20 && ch != 9 && ch != 10 {
                            ok = false;
                            break;
                        }
                    }
                    if ok {
                        if !*first {
                            out_bytes(b",");
                        }
                        *first = false;
                        out_bytes(b"[");
                        out_dec(page as u64);
                        out_bytes(b",");
                        out_dec(off as u64);
                        out_bytes(b",");
                        out_wstr(c);
                        out_bytes(b"]");
                    }
                }
            }
            off += 8;
        }
    }
}

/// The live stat page objects, found by their own vtables; the live one carries the player's object id at +0x38.
unsafe fn find_pages(pages: &mut [usize; 3], found: &mut [usize; 3]) {
    unsafe {
        for i in 0..3 {
            let mut objs = [0usize; 64];
            let n = find_by_vtable(EXE + RVA_VT_PAGE[i], &mut objs);
            found[i] = n;
            for &o in &objs[..n] {
                if *((o + 0x38) as *const u32) != 0 {
                    pages[i] = o;
                    break;
                }
            }
        }
    }
}

unsafe fn run_command() {
    unsafe {
        OUT_LEN = 0;
        if cmd_is(b"ping") {
            out_bytes(b"{\"ok\":1,\"exe\":\"");
            out_hex(EXE as u64);
            out_bytes(b"\",\"engine\":\"");
            out_hex(ENGINE as u64);
            out_bytes(b"\",\"game\":\"");
            out_hex(GAME as u64);
            out_bytes(b"\"}");
        } else if cmd_is(b"state") {
            // No memory scans here (it is polled during loads): the menu comes from the ReadPlayMenu hook.
            let ge = *((GAME + RVA_G_GAME_ENGINE) as *const usize);
            let mut player = 0usize;
            let mut region = 0usize;
            if ge != 0 {
                let gmp: unsafe extern "system" fn(usize) -> usize =
                    core::mem::transmute(GAME + RVA_GET_MAIN_PLAYER);
                player = gmp(ge);
                if player != 0 {
                    let gr: unsafe extern "system" fn(usize) -> usize =
                        core::mem::transmute(ENGINE + RVA_ENTITY_GET_REGION);
                    region = gr(player);
                }
            }
            out_bytes(b"{\"ok\":1,\"menu_state\":");
            if PLAY_MENU != 0 {
                out_dec(*((PLAY_MENU + MENU_CURRENT_STATE) as *const u32) as u64);
            } else {
                out_bytes(b"null");
            }
            out_bytes(b",\"player\":\"");
            out_hex(player as u64);
            out_bytes(b"\",\"region\":\"");
            out_hex(region as u64);
            out_bytes(b"\"}");
        } else if cmd_is(b"quit") {
            PostQuitMessage(0);
            out_bytes(b"{\"ok\":1}");
        } else if cmd_is(b"start") {
            // MainMenu (the object ReadPlayMenu fills) applies a pending state at +600 on its next update
            // (MainMenu::SetState); pending state 10 writes the play menu and creates the LoadingScreen, whose state
            // machine starts the selected character (the one ReadPlayMenu restored from playmenu.cpn).
            if PLAY_MENU == 0 {
                out_bytes(b"{\"ok\":0,\"err\":\"main menu not seen yet\"}");
                return;
            }
            let cur = *((PLAY_MENU + MENU_CURRENT_STATE) as *const u32);
            let pending = *((PLAY_MENU + MENU_PENDING_STATE) as *const u32);
            if pending != 0 || cur == 10 {
                out_bytes(b"{\"ok\":0,\"err\":\"menu busy\",\"cur\":");
                out_dec(cur as u64);
                out_bytes(b",\"pending\":");
                out_dec(pending as u64);
                out_bytes(b"}");
                return;
            }
            *((PLAY_MENU + MENU_PENDING_STATE) as *mut u32) = MENU_STATE_START_GAME;
            out_bytes(b"{\"ok\":1,\"menu\":\"");
            out_hex(PLAY_MENU as u64);
            out_bytes(b"\",\"from_state\":");
            out_dec(cur as u64);
            out_bytes(b"}");
        } else if cmd_is(b"clearhold") {
            // The cached character attributes (GetTotalCharAttribute) stay the load-time snapshot, taken with every
            // passive enabled, while the restoration hold is set. Release it the way the game does.
            let ge = *((GAME + RVA_G_GAME_ENGINE) as *const usize);
            let gmp: unsafe extern "system" fn(usize) -> usize =
                core::mem::transmute(GAME + RVA_GET_MAIN_PLAYER);
            let player = if ge == 0 { 0 } else { gmp(ge) };
            if player == 0 {
                out_bytes(b"{\"ok\":0,\"err\":\"no main player\"}");
                return;
            }
            let bio_of: unsafe extern "system" fn(usize) -> usize =
                core::mem::transmute(GAME + RVA_GET_CHARACTER_BIO);
            let bio = bio_of(player);
            let held = *((bio + BIO_RESTORATION_HOLD) as *const u8);
            if held != 0 {
                let clear: unsafe extern "system" fn(usize, usize) =
                    core::mem::transmute(GAME + RVA_CLEAR_RESTORATION_HOLD);
                clear(bio, player);
            }
            out_bytes(b"{\"ok\":1,\"was_held\":");
            out_dec(held as u64);
            out_bytes(b"}");
        } else if cmd_is(b"raw") {
            let ge = *((GAME + RVA_G_GAME_ENGINE) as *const usize);
            let gmp: unsafe extern "system" fn(usize) -> usize =
                core::mem::transmute(GAME + RVA_GET_MAIN_PLAYER);
            let player = if ge == 0 { 0 } else { gmp(ge) };
            if player == 0 {
                out_bytes(b"{\"ok\":0,\"err\":\"no main player\"}");
                return;
            }
            let total: unsafe extern "system" fn(usize, u32) -> f32 =
                core::mem::transmute(GAME + RVA_TOTAL_CHAR_ATTRIBUTE);
            let oa: unsafe extern "system" fn(usize, f32) -> f32 =
                core::mem::transmute(GAME + RVA_DESIGNER_OA);
            let da: unsafe extern "system" fn(usize, f32) -> f32 =
                core::mem::transmute(GAME + RVA_DESIGNER_DA);
            out_bytes(b"{\"ok\":1,\"attr\":[");
            for t in 0..6u32 {
                if t != 0 {
                    out_bytes(b",");
                }
                out_bytes(b"\"");
                out_hex(total(player, t).to_bits() as u64);
                out_bytes(b"\"");
            }
            out_bytes(b"],\"oa\":\"");
            out_hex(oa(player, 0.0).to_bits() as u64);
            out_bytes(b"\",\"da\":\"");
            out_hex(da(player, 0.0).to_bits() as u64);
            out_bytes(b"\"}");
        } else if cmd_is(b"sheet") {
            let mut pages = [0usize; 3];
            let mut found = [0usize; 3];
            find_pages(&mut pages, &mut found);
            if pages.iter().any(|&p| p == 0) {
                out_bytes(b"{\"ok\":0,\"err\":\"page object without a player id\",\"found\":[");
                for i in 0..3 {
                    if i != 0 {
                        out_bytes(b",");
                    }
                    out_dec(found[i] as u64);
                }
                out_bytes(b"]}");
                return;
            }
            // Two refreshes: page II reads rows such as Critical Damage from the display accumulator that
            // Player::CalculateDamageModifiers (run by pages II and III after those rows) fills, so the first refresh
            // after a load shows the previous (empty) totals. The in-game window refreshes every 500 ms.
            for _ in 0..2 {
                for i in 0..3 {
                    let f: UpdatePageFn = core::mem::transmute(EXE + RVA_UPDATE_PAGE[i]);
                    f(pages[i], 1000);
                }
            }
            out_bytes(b"{\"ok\":1,\"player\":[");
            for i in 0..3 {
                if i != 0 {
                    out_bytes(b",");
                }
                out_dec(*((pages[i] + 0x38) as *const u32) as u64);
            }
            out_bytes(b"],\"text\":[");
            let mut first = true;
            for i in 0..3 {
                page_text(i, pages[i], PAGE_TEXT_BYTES, &mut first);
            }
            out_bytes(b"]}");
        } else {
            out_bytes(b"{\"ok\":0,\"err\":\"unknown command\"}");
        }
    }
}

// ---- Server thread ----
unsafe fn env_port() -> u16 {
    let mut buf = [0u8; 16];
    let n = unsafe { GetEnvironmentVariableA(c"GDHOOK_PORT".as_ptr().cast(), buf.as_mut_ptr(), 16) }
        as usize;
    let mut v: u32 = 0;
    for &c in &buf[..n.min(16)] {
        if c.is_ascii_digit() {
            v = v * 10 + (c - b'0') as u32;
        }
    }
    if v == 0 || v > 65535 { 47011 } else { v as u16 }
}

unsafe fn install() {
    unsafe {
        EXE = GetModuleHandleW(null());
        ENGINE = GetModuleHandleW(ENGINE_DLL.as_ptr());
        GAME = GetModuleHandleW(GAME_DLL.as_ptr());
        OUT = VirtualAlloc(null_mut(), OUT_CAP, 0x3000, 0x04);
        DONE = CreateEventW(null_mut(), 0, 0, null());
        RENDER_TRAMP = trampoline(ENGINE + RVA_ENGINE_RENDER, RENDER_STOLEN);
        GAME_UPDATE_TRAMP = trampoline(GAME + RVA_GAME_UPDATE, GAME_UPDATE_STOLEN);
        READ_PLAY_MENU_TRAMP = trampoline(EXE + RVA_READ_PLAY_MENU, READ_PLAY_MENU_STOLEN);
        write_code(
            EXE + RVA_READ_PLAY_MENU,
            &abs_jmp(read_play_menu_hook as *const () as usize),
        );
        write_code(
            ENGINE + RVA_ENGINE_RENDER,
            &abs_jmp(render_hook as *const () as usize),
        );
        write_code(
            GAME + RVA_GAME_UPDATE,
            &abs_jmp(game_update_hook as *const () as usize),
        );
        let fg = fake_foreground as *const () as usize;
        patch_iat(ENGINE, b"GetForegroundWindow", fg);
        patch_iat(EXE, b"GetForegroundWindow", fg);
    }
}

static mut LINE: [u8; 4096] = [0; 4096];

unsafe fn serve(client: usize) {
    unsafe {
        let line = &mut LINE;
        let mut len = 0usize;
        loop {
            let n = recv(
                client,
                line.as_mut_ptr().add(len),
                (line.len() - len) as i32,
                0,
            );
            if n <= 0 {
                return;
            }
            len += n as usize;
            while let Some(nl) = line[..len].iter().position(|&b| b == b'\n') {
                let mut l = nl;
                if l > 0 && line[l - 1] == b'\r' {
                    l -= 1;
                }
                memcpy(CMD.as_mut_ptr(), line.as_ptr(), l);
                CMD_LEN = l;
                CMD_KIND = if cmd_is(b"ping") { 1 } else { 2 };
                PENDING.store(1, Ordering::Release);
                let ok = WaitForSingleObject(DONE, 30_000) == 0;
                if !ok {
                    let m = b"{\"ok\":0,\"err\":\"main thread timeout\"}\n";
                    send(client, m.as_ptr(), m.len() as i32, 0);
                } else {
                    *OUT.add(OUT_LEN) = b'\n';
                    let total = OUT_LEN + 1;
                    let mut sent = 0;
                    while sent < total {
                        let s = send(client, OUT.add(sent), (total - sent).min(1 << 20) as i32, 0);
                        if s <= 0 {
                            return;
                        }
                        sent += s as usize;
                    }
                }
                memmove(line.as_mut_ptr(), line.as_ptr().add(nl + 1), len - nl - 1);
                len -= nl + 1;
            }
            if len == line.len() {
                len = 0;
            }
        }
    }
}

unsafe extern "system" fn server_thread(_: *mut c_void) -> u32 {
    unsafe {
        let mut wsa = [0u8; 512];
        WSAStartup(0x0202, wsa.as_mut_ptr());
        let s = socket(2, 1, 6);
        let one: u32 = 1;
        setsockopt(s, 0xffff, 0x0004, (&one as *const u32).cast(), 4); // SO_REUSEADDR
        let a = SockAddrIn {
            family: 2,
            port: env_port().to_be(),
            addr: u32::from_be_bytes([127, 0, 0, 1]).to_be(),
            zero: [0; 8],
        };
        if bind(s, &a, core::mem::size_of::<SockAddrIn>() as i32) != 0 || listen(s, 4) != 0 {
            return 1;
        }
        loop {
            let c = accept(s, null_mut(), null_mut());
            if c == usize::MAX {
                continue;
            }
            serve(c);
            closesocket(c);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn dll_main(_h: H, _reason: u32, _r: *mut c_void) -> i32 {
    1
}

/// 0 = not checked yet, 1 = harness off (no GDHOOK_PORT), 2 = installing, 3 = installed.
static ARM: AtomicU32 = AtomicU32::new(0);

#[inline(never)]
unsafe fn arm() {
    if ARM
        .compare_exchange(0, 2, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }
    unsafe {
        let mut buf = [0u8; 16];
        if GetEnvironmentVariableA(c"GDHOOK_PORT".as_ptr().cast(), buf.as_mut_ptr(), 16) == 0 {
            ARM.store(1, Ordering::Release);
            return;
        }
        if GetModuleHandleW(ENGINE_DLL.as_ptr()) == 0 || GetModuleHandleW(GAME_DLL.as_ptr()) == 0 {
            ARM.store(0, Ordering::Release); // too early: try again on a later call
            return;
        }
        let path = &raw mut CRASH_PATH;
        let n = GetEnvironmentVariableA(
            c"GDHOOK_CRASH_LOG".as_ptr().cast(),
            (*path).as_mut_ptr(),
            519,
        );
        if n == 0 || n >= 519 {
            (*path)[0] = 0;
        }
        install();
        AddVectoredExceptionHandler(1, veh);
        CreateThread(null_mut(), 0, server_thread, null_mut(), 0, null_mut());
        ARM.store(3, Ordering::Release);
    }
}

// ---- The winmm exports the game imports ----
#[unsafe(no_mangle)]
pub unsafe extern "system" fn timeGetTime() -> u32 {
    if ARM.load(Ordering::Relaxed) == 0 {
        unsafe { arm() };
    }
    unsafe { GetTickCount() }
}
#[unsafe(no_mangle)]
pub extern "system" fn timeBeginPeriod(_ms: u32) -> u32 {
    0
}
#[unsafe(no_mangle)]
pub extern "system" fn timeEndPeriod(_ms: u32) -> u32 {
    0
}
