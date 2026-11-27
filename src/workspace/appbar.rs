//! AppBar (application desktop toolbar) registration for Workspace windows.
//!
//! `SHAppBarMessage(ABM_SETPOS)` makes the shell reserve the bar's strip of the work
//! area, so every other application's maximized window stops at it — what
//! `zwlr_layer_shell_v1`'s exclusive zone does on Wayland. A window opts in from
//! Settings › Window, which stores the [`Bar`] in the window's saved state; the shell
//! then owns the window's frame, so the Workspace stops placing it (`DesktopProbe::app_bar`).
//!
//! The shell's notifications arrive at this module's own subclass procedure: a work-area
//! change re-places the bar, a full-screen application drops it behind, and
//! `TaskbarCreated` re-registers it after Explorer restarted (the shell forgets every
//! registration then). A bar also follows its window to another monitor: the reservation
//! is per monitor, so crossing one re-docks the window on the new monitor's edge.

use std::{
    mem::size_of,
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
};

use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM},
    Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow},
    UI::{
        HiDpi::GetDpiForWindow,
        Shell::{
            ABE_BOTTOM, ABE_LEFT, ABE_RIGHT, ABE_TOP, ABM_GETSTATE, ABM_NEW, ABM_QUERYPOS,
            ABM_REMOVE, ABM_SETPOS, ABN_FULLSCREENAPP, ABN_POSCHANGED, ABN_STATECHANGE,
            ABS_ALWAYSONTOP, APPBARDATA, DefSubclassProc, RemoveWindowSubclass, SHAppBarMessage,
            SetWindowSubclass,
        },
        WindowsAndMessaging::{
            HWND_BOTTOM, HWND_TOPMOST, MoveWindow, RegisterWindowMessageW, SWP_NOACTIVATE,
            SWP_NOMOVE, SWP_NOSIZE, SetWindowPos, USER_DEFAULT_SCREEN_DPI, WM_NCDESTROY,
            WM_WINDOWPOSCHANGED,
        },
    },
};

use super::bar::{Bar, BarEdge};

/// A bar as the shell knows it: the requested strip and the monitor it was reserved on.
#[derive(Clone, Copy, Debug)]
struct Placed {
    bar: Bar,
    /// The strip's `HMONITOR` as an `isize`, or 0 before the first placement.
    monitor: isize,
}

const SUBCLASS_ID: usize = 0x7461_6662;

/// Windows carrying this module's subclass, with the strip each reserved. An entry with
/// `None` is a window that used to be a bar: it keeps the subclass, so it can become one
/// again without installing a second procedure.
static BARS: Mutex<Vec<(isize, Option<Placed>)>> = Mutex::new(Vec::new());

fn bars() -> MutexGuard<'static, Vec<(isize, Option<Placed>)>> {
    BARS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The window's bar, copied out so no caller holds the lock across a message.
fn placed(hwnd: HWND) -> Option<Placed> {
    bars()
        .iter()
        .find(|(handle, _)| *handle == hwnd as isize)
        .and_then(|(_, placed)| *placed)
}

fn subclassed(hwnd: HWND) -> bool {
    bars().iter().any(|(handle, _)| *handle == hwnd as isize)
}

fn set_entry(hwnd: HWND, placed: Option<Placed>) {
    let mut bars = bars();
    match bars.iter_mut().find(|(handle, _)| *handle == hwnd as isize) {
        Some((_, entry)) => *entry = placed,
        None => bars.push((hwnd as isize, placed)),
    }
}

/// Whether `hwnd` is a registered bar; the shell then owns its frame, so the Workspace
/// must not place it inside the work area it carves out for itself.
pub(super) fn is_bar(hwnd: isize) -> bool {
    placed(hwnd as HWND).is_some()
}

/// Registers the window as an appbar on the edge `bar` asks for, or gives the strip back
/// when `bar` is `None`. The window keeps this module's subclass either way, so a window
/// can be toggled while it lives.
pub(crate) fn set(hwnd: isize, bar: Option<Bar>) {
    let window = hwnd as HWND;
    let wanted = bar.map(Bar::clamped);
    if placed(window).map(|placed| placed.bar) == wanted {
        return;
    }
    release(window);
    let Some(bar) = wanted else {
        return;
    };
    if !subclassed(window) {
        // SAFETY: `window` belongs to this process; the procedure removes itself on
        // WM_NCDESTROY, which every window receives before it is destroyed.
        if unsafe { SetWindowSubclass(window, Some(subclass), SUBCLASS_ID, 0) } == 0 {
            return;
        }
    }
    set_entry(window, Some(Placed { bar, monitor: 0 }));
    register(window);
    displace(window);
}

/// Adds the window to the shell's appbar list, with this module's callback.
fn register(hwnd: HWND) {
    let mut data = data(hwnd, placed(hwnd));
    // SAFETY: `data` is a live `APPBARDATA` of a window of this thread.
    unsafe { SHAppBarMessage(ABM_NEW, &mut data) };
}

/// Unregisters the bar so the shell gives its strip back.
fn release(hwnd: HWND) {
    if placed(hwnd).is_none() {
        return;
    }
    let mut data = data(hwnd, None);
    // SAFETY: `data` is a live `APPBARDATA` of a window of this thread.
    unsafe { SHAppBarMessage(ABM_REMOVE, &mut data) };
    set_entry(hwnd, None);
}

/// Gives the strip back and stops the notifications: the window is going away.
fn detach(hwnd: HWND) {
    release(hwnd);
    bars().retain(|(handle, _)| *handle != hwnd as isize);
    // SAFETY: removing this module's own subclass from the window.
    unsafe { RemoveWindowSubclass(hwnd, Some(subclass), SUBCLASS_ID) };
}

/// An `APPBARDATA` for `hwnd` with the members every appbar message needs.
fn data(hwnd: HWND, placed: Option<Placed>) -> APPBARDATA {
    APPBARDATA {
        cbSize: size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        uCallbackMessage: messages().0,
        uEdge: placed.map_or(0, |placed| edge(placed.bar.edge)),
        rc: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        lParam: 0,
    }
}

fn edge(edge: BarEdge) -> u32 {
    match edge {
        BarEdge::Top => ABE_TOP,
        BarEdge::Bottom => ABE_BOTTOM,
        BarEdge::Left => ABE_LEFT,
        BarEdge::Right => ABE_RIGHT,
    }
}

/// `(this module's callback, `TaskbarCreated`)`, registered with the system once.
fn messages() -> (u32, u32) {
    static MESSAGES: OnceLock<(u32, u32)> = OnceLock::new();
    *MESSAGES.get_or_init(|| {
        (
            register_message("Taffymeters.AppBar"),
            register_message("TaskbarCreated"),
        )
    })
}

fn register_message(name: &str) -> u32 {
    let mut name: Vec<u16> = name.encode_utf16().collect();
    name.push(0);
    // SAFETY: `name` is NUL-terminated and lives for the call.
    unsafe { RegisterWindowMessageW(name.as_ptr()) }
}

/// Asks the shell for the bar's strip of its monitor and moves the window onto it.
fn displace(hwnd: HWND) {
    let Some(placed) = placed(hwnd) else {
        return;
    };
    let Some((monitor, bounds)) = monitor_rect(hwnd) else {
        return;
    };
    record_monitor(hwnd, monitor);
    let bar = placed.bar;
    // The setting is in logical points; `ABM_SETPOS` and `MoveWindow` take pixels.
    let thickness = thickness_px(hwnd, bar);
    let mut data = data(hwnd, Some(placed));
    data.rc = match bar.edge {
        BarEdge::Left => RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.left + thickness,
            bottom: bounds.bottom,
        },
        BarEdge::Right => RECT {
            left: bounds.right - thickness,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.bottom,
        },
        BarEdge::Bottom => RECT {
            left: bounds.left,
            top: bounds.bottom - thickness,
            right: bounds.right,
            bottom: bounds.bottom,
        },
        BarEdge::Top => RECT {
            left: bounds.left,
            top: bounds.top,
            right: bounds.right,
            bottom: bounds.top + thickness,
        },
    };
    // SAFETY: `data` is a live `APPBARDATA` of a window of this thread; the shell
    // adjusts `rc` in place, and `MoveWindow` only moves this window.
    unsafe {
        SHAppBarMessage(ABM_QUERYPOS, &mut data);
        // The query subtracts rectangles away, dropping the proposed thickness.
        match bar.edge {
            BarEdge::Left => data.rc.right = data.rc.left + thickness,
            BarEdge::Right => data.rc.left = data.rc.right - thickness,
            BarEdge::Bottom => data.rc.top = data.rc.bottom - thickness,
            BarEdge::Top => data.rc.bottom = data.rc.top + thickness,
        }
        SHAppBarMessage(ABM_SETPOS, &mut data);
        MoveWindow(
            hwnd,
            data.rc.left,
            data.rc.top,
            data.rc.right - data.rc.left,
            data.rc.bottom - data.rc.top,
            1,
        );
    }
}

/// The strip's thickness at the window's DPI: the setting is in logical points.
fn thickness_px(hwnd: HWND, bar: Bar) -> i32 {
    // SAFETY: a window of this thread; the call only queries its DPI.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi <= USER_DEFAULT_SCREEN_DPI {
        return bar.thickness;
    }
    let scale = f64::from(dpi) / f64::from(USER_DEFAULT_SCREEN_DPI);
    (f64::from(bar.thickness) * scale).round() as i32
}

/// The monitor's handle and bounds, in the virtual-screen coordinates `ABM_SETPOS` takes.
fn monitor_rect(hwnd: HWND) -> Option<(isize, RECT)> {
    // SAFETY: a window of this thread; the call only looks its monitor up.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        rcMonitor: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        rcWork: RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        },
        dwFlags: 0,
    };
    // SAFETY: `info` announces its own size and outlives the call.
    (unsafe { GetMonitorInfoW(monitor, &mut info) } != 0)
        .then_some((monitor as isize, info.rcMonitor))
}

/// Records the monitor the bar reserves, so a later move can tell it left.
fn record_monitor(hwnd: HWND, monitor: isize) {
    if let Some((_, Some(placed))) = bars()
        .iter_mut()
        .find(|(handle, _)| *handle == hwnd as isize)
    {
        placed.monitor = monitor;
    }
}

/// A bar belongs to the monitor its window is on: when the window crosses to another
/// one, the reservation follows it rather than staying behind.
fn follow_monitor(hwnd: HWND) {
    let Some(placed) = placed(hwnd) else {
        return;
    };
    // Unknown before the first placement: `displace` records it then.
    if placed.monitor == 0
        || monitor_rect(hwnd).is_none_or(|(monitor, _)| monitor == placed.monitor)
    {
        return;
    }
    displace(hwnd);
}

/// Follows the taskbar's always-on-top state, as the shell expects of an appbar.
fn always_on_top(hwnd: HWND) {
    let mut data = data(hwnd, placed(hwnd));
    // SAFETY: `data` is a live `APPBARDATA` of a window of this thread.
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut data) } as u32;
    let after = if state & ABS_ALWAYSONTOP != 0 {
        HWND_TOPMOST
    } else {
        HWND_BOTTOM
    };
    // SAFETY: a window of this thread; z-order only.
    unsafe {
        SetWindowPos(
            hwnd,
            after,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
    };
}

/// A full-screen application owns the whole screen: the bar drops behind it until the
/// last one closes.
fn fullscreen(hwnd: HWND, opening: bool) {
    if opening {
        // SAFETY: a window of this thread; z-order only.
        unsafe {
            SetWindowPos(
                hwnd,
                HWND_BOTTOM,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
    } else {
        always_on_top(hwnd);
    }
}

unsafe extern "system" fn subclass(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    let (callback, taskbar_created) = messages();
    if message == taskbar_created {
        // Explorer restarted: the shell forgot every appbar, so register again.
        if placed(hwnd).is_some() {
            register(hwnd);
            displace(hwnd);
        }
    } else if message == callback {
        match wparam as u32 {
            ABN_POSCHANGED => displace(hwnd),
            ABN_STATECHANGE => always_on_top(hwnd),
            ABN_FULLSCREENAPP => fullscreen(hwnd, lparam != 0),
            _ => {}
        }
        return 0;
    } else if message == WM_NCDESTROY {
        detach(hwnd);
    }
    // SAFETY: forwarding this window's message.
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    // After the move is applied, so the re-dock is not undone by the message's own
    // `WINDOWPOS`. A re-dock raises one more `WM_WINDOWPOSCHANGED`, which finds the
    // bar already on the recorded monitor and stops there.
    if message == WM_WINDOWPOSCHANGED {
        follow_monitor(hwnd);
    }
    result
}
