//! The editor window inside the host (Windows: a child window that shows the editor's pixels).

use crate::Shared;
use std::sync::Arc;
use vst3::Steinberg::*;

#[cfg(not(windows))]
pub unsafe fn create(_shared: Arc<Shared>) -> *mut IPlugView {
    std::ptr::null_mut()
}

#[cfg(windows)]
pub unsafe fn create(shared: Arc<Shared>) -> *mut IPlugView {
    win::create(shared)
}

#[cfg(windows)]
mod win {
    use super::*;
    use crate::gui::{button, Editor};
    use std::cell::{Cell, RefCell};
    use std::ffi::c_void;
    use vst3::{Class, ComPtr, ComWrapper};
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_MENU, VK_SHIFT};
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const WM_RESIZE_ME: u32 = WM_APP + 7;

    struct Win {
        hwnd: HWND,
        editor: Editor,
        events: Vec<egui::Event>,
        frame: *mut IPlugFrame,
        view: *mut IPlugView,
        bgra: Vec<u8>,
    }

    pub unsafe fn create(shared: Arc<Shared>) -> *mut IPlugView {
        let v = ComWrapper::new(View { shared, win: RefCell::new(None), frame: RefCell::new(None), me: Cell::new(std::ptr::null_mut()) });
        v.me.set(v.as_com_ref::<IPlugView>().unwrap().as_ptr());
        v.to_com_ptr::<IPlugView>().unwrap().into_raw()
    }

    struct View {
        shared: Arc<Shared>,
        win: RefCell<Option<Box<Win>>>,
        frame: RefCell<Option<ComPtr<IPlugFrame>>>,
        me: Cell<*mut IPlugView>,
    }

    impl Class for View {
        type Interfaces = (IPlugView,);
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn modifiers() -> egui::Modifiers {
        let down = |k: u16| unsafe { GetKeyState(k as i32) } < 0;
        let ctrl = down(VK_CONTROL);
        egui::Modifiers { alt: down(VK_MENU), ctrl, shift: down(VK_SHIFT), mac_cmd: false, command: ctrl }
    }

    unsafe fn class() -> *const u16 {
        static NAME: std::sync::OnceLock<Vec<u16>> = std::sync::OnceLock::new();
        let name = NAME.get_or_init(|| wide("DragonStockEditor"));
        static REG: std::sync::Once = std::sync::Once::new();
        REG.call_once(|| {
            let wc = WNDCLASSW {
                style: CS_DBLCLKS | CS_OWNDC,
                lpfnWndProc: Some(proc_),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: module(),
                hIcon: std::ptr::null_mut(),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: std::ptr::null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: name.as_ptr(),
            };
            RegisterClassW(&wc);
        });
        name.as_ptr()
    }

    /// This DLL's module handle (the window class belongs to it).
    unsafe fn module() -> HINSTANCE {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleExW, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT};
        let mut h: HMODULE = std::ptr::null_mut();
        if GetModuleHandleExW(GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, module as usize as *const u16, &mut h) == 0 {
            return GetModuleHandleW(std::ptr::null());
        }
        h
    }

    unsafe fn win_of(hwnd: HWND) -> Option<&'static mut Win> {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Win;
        p.as_mut()
    }

    fn pos(lp: LPARAM, ppp: f32) -> egui::Pos2 {
        let x = (lp & 0xffff) as u16 as i16 as f32;
        let y = ((lp >> 16) & 0xffff) as u16 as i16 as f32;
        egui::pos2(x / ppp, y / ppp)
    }

    unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let Some(w) = win_of(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
        let ppp = w.editor.ppp;
        let press = |w: &mut Win, b: u8, down: bool| {
            w.events.push(egui::Event::PointerButton { pos: pos(lp, ppp), button: button(b), pressed: down, modifiers: modifiers() });
        };
        match msg {
            WM_ERASEBKGND => return 1,
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(hwnd, &mut ps);
                let mut rc: RECT = std::mem::zeroed();
                GetClientRect(hwnd, &mut rc);
                let (cw, ch) = ((rc.right - rc.left).max(1) as usize, (rc.bottom - rc.top).max(1) as usize);
                let events = std::mem::take(&mut w.events);
                w.editor.frame(events, modifiers(), cw, ch);
                w.bgra.resize(cw * ch * 4, 0);
                for (d, s) in w.bgra.chunks_exact_mut(4).zip(w.editor.pixels.chunks_exact(4)) {
                    d[0] = s[2];
                    d[1] = s[1];
                    d[2] = s[0];
                    d[3] = 255;
                }
                let mut bi: BITMAPINFO = std::mem::zeroed();
                bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
                bi.bmiHeader.biWidth = cw as i32;
                bi.bmiHeader.biHeight = -(ch as i32);
                bi.bmiHeader.biPlanes = 1;
                bi.bmiHeader.biBitCount = 32;
                bi.bmiHeader.biCompression = BI_RGB;
                SetDIBitsToDevice(dc, 0, 0, cw as u32, ch as u32, 0, 0, 0, ch as u32, w.bgra.as_ptr() as *const c_void, &bi, DIB_RGB_COLORS);
                EndPaint(hwnd, &ps);
                let (_, want) = w.editor.want_pixels();
                if (want - ch as i32).abs() > 2 {
                    PostMessageW(hwnd, WM_RESIZE_ME, 0, 0);
                }
                return 0;
            }
            WM_RESIZE_ME => {
                let (ww, wh) = w.editor.want_pixels();
                let mut r = ViewRect { left: 0, top: 0, right: ww, bottom: wh };
                if let Some(f) = vst3::ComRef::from_raw(w.frame) {
                    use vst3::Steinberg::IPlugFrameTrait;
                    if f.resizeView(w.view, &mut r) != kResultOk {
                        SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                } else {
                    SetWindowPos(hwnd, std::ptr::null_mut(), 0, 0, ww, wh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                }
                InvalidateRect(hwnd, std::ptr::null(), 0);
                return 0;
            }
            WM_TIMER => {
                if w.editor.needs_frame() {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                }
                return 0;
            }
            WM_MOUSEMOVE => w.events.push(egui::Event::PointerMoved(pos(lp, ppp))),
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                SetCapture(hwnd);
                press(w, 0, true);
            }
            WM_LBUTTONUP => {
                ReleaseCapture();
                press(w, 0, false);
            }
            WM_RBUTTONDOWN | WM_RBUTTONDBLCLK => press(w, 1, true),
            WM_RBUTTONUP => press(w, 1, false),
            WM_MOUSEWHEEL => {
                let d = ((wp >> 16) & 0xffff) as u16 as i16 as f32 / 120.0;
                w.events.push(egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: egui::vec2(0.0, d), modifiers: modifiers() });
            }
            WM_MOUSEACTIVATE => {
                SetFocus(hwnd);
                return MA_ACTIVATE as LRESULT;
            }
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
        w.editor.dirty = true;
        InvalidateRect(hwnd, std::ptr::null(), 0);
        0
    }

    use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;

    impl IPlugViewTrait for View {
        unsafe fn isPlatformTypeSupported(&self, t: FIDString) -> tresult {
            if !t.is_null() && std::ffi::CStr::from_ptr(t).to_bytes() == b"HWND" {
                kResultTrue
            } else {
                kResultFalse
            }
        }
        unsafe fn attached(&self, parent: *mut c_void, _t: FIDString) -> tresult {
            if parent.is_null() {
                return kResultFalse;
            }
            let dpi = GetDpiForWindow(parent as HWND);
            let ppp = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 };
            let editor = Editor::new(self.shared.clone(), ppp);
            let (w, h) = editor.want_pixels();
            let hwnd = CreateWindowExW(0, class(), std::ptr::null(), WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS, 0, 0, w, h, parent as HWND, std::ptr::null_mut(), module(), std::ptr::null());
            if hwnd.is_null() {
                return kResultFalse;
            }
            let frame = self.frame.borrow().as_ref().map(|f| f.as_ptr()).unwrap_or(std::ptr::null_mut());
            let mut b = Box::new(Win { hwnd, editor, events: Vec::new(), frame, view: self.me.get(), bgra: Vec::new() });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *b as *mut Win as isize);
            *self.win.borrow_mut() = Some(b);
            SetTimer(hwnd, 1, 30, None);
            InvalidateRect(hwnd, std::ptr::null(), 0);
            kResultOk
        }
        unsafe fn removed(&self) -> tresult {
            if let Some(w) = self.win.borrow_mut().take() {
                KillTimer(w.hwnd, 1);
                SetWindowLongPtrW(w.hwnd, GWLP_USERDATA, 0);
                DestroyWindow(w.hwnd);
            }
            kResultOk
        }
        unsafe fn onWheel(&self, _d: f32) -> tresult {
            kResultFalse
        }
        unsafe fn onKeyDown(&self, _k: char16, _c: int16, _m: int16) -> tresult {
            kResultFalse
        }
        unsafe fn onKeyUp(&self, _k: char16, _c: int16, _m: int16) -> tresult {
            kResultFalse
        }
        unsafe fn getSize(&self, size: *mut ViewRect) -> tresult {
            if size.is_null() {
                return kInvalidArgument;
            }
            let (w, h) = match self.win.borrow().as_ref() {
                Some(win) => win.editor.want_pixels(),
                None => Editor::new(self.shared.clone(), 1.0).want_pixels(),
            };
            *size = ViewRect { left: 0, top: 0, right: w, bottom: h };
            kResultOk
        }
        unsafe fn onSize(&self, r: *mut ViewRect) -> tresult {
            if let (Some(r), Some(w)) = (r.as_ref(), self.win.borrow().as_ref()) {
                SetWindowPos(w.hwnd, std::ptr::null_mut(), 0, 0, r.right - r.left, r.bottom - r.top, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
                InvalidateRect(w.hwnd, std::ptr::null(), 0);
            }
            kResultOk
        }
        unsafe fn onFocus(&self, _s: TBool) -> tresult {
            kResultOk
        }
        unsafe fn setFrame(&self, frame: *mut IPlugFrame) -> tresult {
            *self.frame.borrow_mut() = vst3::ComRef::from_raw(frame).map(|f| f.to_com_ptr());
            if let Some(w) = self.win.borrow_mut().as_mut() {
                w.frame = frame;
            }
            kResultOk
        }
        unsafe fn canResize(&self) -> tresult {
            kResultFalse
        }
        unsafe fn checkSizeConstraint(&self, r: *mut ViewRect) -> tresult {
            if let Some(r) = r.as_mut() {
                let (w, h) = match self.win.borrow().as_ref() {
                    Some(win) => win.editor.want_pixels(),
                    None => (r.right - r.left, r.bottom - r.top),
                };
                r.right = r.left + w;
                r.bottom = r.top + h;
            }
            kResultTrue
        }
    }
}
