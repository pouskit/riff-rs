//! Win32 side of the taskbar buttons: subclass of the main window, images, theme. Every `unsafe` block of `taskbar`
//! is here.
//!
//! The procedure runs on the thread of the window, and a taskbar call lets further messages into it: nothing is
//! borrowed across a call, and every caller keeps its own reference to what it uses.

use crate::system::SystemEvent;
use crate::system::taskbar::{Bar, Button, Buttons, Glyph, State, command_of, glyph};
use std::cell::RefCell;
use std::ffi::c_void;
use std::rc::Rc;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{
  BI_RGB, BITMAPINFO, BITMAPINFOHEADER, COLOR_WINDOWTEXT, CreateBitmap, CreateDIBSection,
  DIB_RGB_COLORS, DeleteObject, GetSysColor,
};
use windows::Win32::System::Com::{
  CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Shell::{
  DefSubclassProc, ITaskbarList3, RemoveWindowSubclass, SetWindowSubclass, THB_FLAGS, THB_ICON,
  THB_TOOLTIP, THBF_DISABLED, THBF_ENABLED, THBN_CLICKED, THUMBBUTTON, TaskbarList,
};
use windows::Win32::UI::WindowsAndMessaging::{
  ChangeWindowMessageFilterEx, CreateIconIndirect, DestroyIcon, HICON, ICONINFO, MSGFLT_ALLOW,
  RegisterWindowMessageW, SM_CXSMICON, SPI_GETHIGHCONTRAST, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
  SystemParametersInfoW, WM_COMMAND, WM_DPICHANGED, WM_NCDESTROY, WM_SETTINGCHANGE,
  WM_SYSCOLORCHANGE,
};
use windows::core::w;

const SUBCLASS_ID: usize = 0x5249_4646;
const SHAPES: [Glyph; 4] = [Glyph::Previous, Glyph::Play, Glyph::Pause, Glyph::Next];

/// Size and color of the images.
type Look = (u32, [u8; 3]);

/// Images of the four shapes, for one size and color.
struct Icons {
  look: Look,
  all: [Option<HICON>; 4],
}

impl Icons {
  fn new(size: u32, color: [u8; 3]) -> Self {
    let all = SHAPES.map(|shape| {
      icon(size, &glyph(shape, size, color))
        .inspect_err(|error| tracing::warn!(%error, "taskbar button image not created"))
        .ok()
    });
    Self {
      look: (size, color),
      all,
    }
  }

  fn get(&self, shape: Glyph) -> Option<HICON> {
    SHAPES
      .iter()
      .zip(self.all)
      .find_map(|(of, icon)| (*of == shape).then_some(icon).flatten())
  }

  #[cfg(test)]
  fn complete(&self) -> bool {
    self.all.iter().all(Option::is_some)
  }
}

impl Drop for Icons {
  fn drop(&mut self) {
    for icon in self.all.into_iter().flatten() {
      // SAFETY: created by `icon`, owned by this value alone, destroyed once.
      let _ = unsafe { DestroyIcon(icon) };
    }
  }
}

/// Icon from a `size` x `size` BGRA image, top row first.
fn icon(size: u32, pixels: &[u8]) -> windows::core::Result<HICON> {
  let side = size as i32;
  let info = BITMAPINFO {
    bmiHeader: BITMAPINFOHEADER {
      biSize: size_of::<BITMAPINFOHEADER>() as u32,
      biWidth: side,
      // Negative: the first row is the top one.
      biHeight: -side,
      biPlanes: 1,
      biBitCount: 32,
      biCompression: BI_RGB.0,
      ..Default::default()
    },
    ..Default::default()
  };
  let mut bits: *mut c_void = std::ptr::null_mut();
  // SAFETY: `info` describes a 32 bit bitmap without palette and `bits` is a valid output.
  let color = unsafe { CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut bits, None, 0) }?;
  let length = (size * size * 4) as usize;
  if !bits.is_null() && pixels.len() == length {
    // SAFETY: the section holds `size * size` pixels of 4 bytes, as many as `pixels`, checked above.
    unsafe { std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), length) };
  }
  // Transparency comes from the alpha channel: the mask is all zero, in rows aligned on 16 bits.
  let zeros = vec![0u8; (size.div_ceil(16) * 2 * size) as usize];
  // SAFETY: `zeros` holds the rows of a one bit bitmap of this size and lives during the call.
  let mask = unsafe { CreateBitmap(side, side, 1, 1, Some(zeros.as_ptr().cast())) };
  let parts = ICONINFO {
    fIcon: true.into(),
    hbmMask: mask,
    hbmColor: color,
    ..Default::default()
  };
  // SAFETY: both bitmaps are alive; the icon gets its own copies.
  let icon = unsafe { CreateIconIndirect(&parts) };
  // SAFETY: bitmaps created above, not selected anywhere, deleted once.
  unsafe {
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
  }
  icon
}

fn high_contrast() -> bool {
  let mut value = HIGHCONTRASTW {
    cbSize: size_of::<HIGHCONTRASTW>() as u32,
    ..Default::default()
  };
  // SAFETY: `value` is the structure this action fills, with its size in both places.
  let read = unsafe {
    SystemParametersInfoW(
      SPI_GETHIGHCONTRAST,
      value.cbSize,
      Some(std::ptr::from_mut(&mut value).cast()),
      SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
  };
  read.is_ok() && value.dwFlags.contains(HCF_HIGHCONTRASTON)
}

/// Theme of the taskbar, not of the applications. Unknown: dark.
fn light_taskbar() -> bool {
  let mut value = 0u32;
  let mut size = size_of::<u32>() as u32;
  // SAFETY: static nul-terminated names; `value` and `size` are valid outputs of the announced size.
  let status = unsafe {
    RegGetValueW(
      HKEY_CURRENT_USER,
      w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
      w!("SystemUsesLightTheme"),
      RRF_RT_REG_DWORD,
      None,
      Some(std::ptr::from_mut(&mut value).cast()),
      Some(&mut size),
    )
  };
  status.is_ok() && value != 0
}

fn look(window: HWND) -> Look {
  let color = if high_contrast() {
    // SAFETY: reads a system color, no pointer involved. The value is 0x00BBGGRR.
    let [red, green, blue, _] = unsafe { GetSysColor(COLOR_WINDOWTEXT) }.to_le_bytes();
    [red, green, blue]
  } else if light_taskbar() {
    [0; 3]
  } else {
    [255; 3]
  };
  // SAFETY: both calls only read; a window that is gone gives 0.
  let size = unsafe {
    let dpi = match GetDpiForWindow(window) {
      0 => 96,
      dpi => dpi,
    };
    GetSystemMetricsForDpi(SM_CXSMICON, dpi)
  };
  (u32::try_from(size).unwrap_or(0).max(16), color)
}

/// The taskbar of Explorer, for one window.
struct Shell {
  list: ITaskbarList3,
  window: HWND,
  icons: Rc<RefCell<Rc<Icons>>>,
}

impl Shell {
  fn native(button: &Button, icons: &Icons) -> THUMBBUTTON {
    let mut native = THUMBBUTTON {
      dwMask: THB_TOOLTIP | THB_FLAGS,
      iId: u32::from(button.id),
      dwFlags: if button.enabled {
        THBF_ENABLED
      } else {
        THBF_DISABLED
      },
      ..Default::default()
    };
    if let Some(icon) = icons.get(button.glyph) {
      native.dwMask |= THB_ICON;
      native.hIcon = icon;
    }
    // The last unit stays zero.
    for (slot, unit) in native
      .szTip
      .iter_mut()
      .take(259)
      .zip(button.tooltip.encode_utf16())
    {
      *slot = unit;
    }
    native
  }

  /// Gives the buttons to `call`, with images that stay alive until it returns.
  fn with(
    &self,
    buttons: &[Button; 3],
    call: impl FnOnce(&[THUMBBUTTON]) -> windows::core::Result<()>,
  ) -> bool {
    let icons = Rc::clone(&self.icons.borrow());
    let native = buttons
      .each_ref()
      .map(|button| Self::native(button, &icons));
    call(&native)
      .inspect_err(|error| tracing::debug!(%error, "taskbar buttons not taken"))
      .is_ok()
  }
}

impl Bar for Shell {
  fn add(&self, buttons: &[Button; 3]) -> bool {
    // SAFETY: COM object of this thread; the array lives during the call.
    self.with(buttons, |all| unsafe {
      self.list.ThumbBarAddButtons(self.window, all)
    })
  }

  fn update(&self, buttons: &[Button; 3]) -> bool {
    // SAFETY: COM object of this thread; the array lives during the call.
    self.with(buttons, |all| unsafe {
      self.list.ThumbBarUpdateButtons(self.window, all)
    })
  }
}

/// COM on the window thread for as long as the value lives.
struct Com(bool);

impl Com {
  fn join() -> Self {
    // SAFETY: balanced by `Drop` on the same thread when it succeeds.
    Self(unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) }.is_ok())
  }
}

impl Drop for Com {
  fn drop(&mut self) {
    if self.0 {
      // SAFETY: `join` succeeded on this thread: the value is not `Send`.
      unsafe { CoUninitialize() };
    }
  }
}

/// Memory shared by the [`Taskbar`] handle and the window procedure. Fields are dropped in order: the taskbar
/// object goes before COM.
struct Window {
  handle: HWND,
  /// Message of Explorer when the taskbar button of a window appears. 0: not registered.
  created: u32,
  events: UnboundedSender<SystemEvent>,
  buttons: Buttons<Shell>,
  icons: Rc<RefCell<Rc<Icons>>>,
  _com: Com,
}

impl Window {
  /// The taskbar button exists, or may: new taskbar object, buttons added to it.
  fn button_created(&self) {
    // SAFETY: COM is joined on this thread; the class and interface are those of the shell.
    let list = unsafe {
      CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
        .and_then(|list| list.HrInit().map(|()| list))
    };
    match list {
      Ok(list) => self.buttons.created(Shell {
        list,
        window: self.handle,
        icons: Rc::clone(&self.icons),
      }),
      Err(error) => tracing::warn!(%error, "taskbar buttons unavailable"),
    }
  }

  /// Theme, contrast or scale may have changed: images drawn again if so.
  fn follow_look(&self) {
    let (size, color) = look(self.handle);
    if self.icons.borrow().look == (size, color) {
      return;
    }
    // The former images are destroyed after the buttons took the new ones.
    let former = self.icons.replace(Rc::new(Icons::new(size, color)));
    self.buttons.refresh();
    drop(former);
  }
}

unsafe extern "system" fn subclass_proc(
  handle: HWND,
  message: u32,
  wparam: WPARAM,
  lparam: LPARAM,
  id: usize,
  data: usize,
) -> LRESULT {
  let pointer = data as *const Window;
  // SAFETY: `data` comes from `Rc::into_raw` in `install`, and that reference is only given back below, once the
  // subclass is removed. This call takes its own, which outlives a destruction received while it runs.
  let window = unsafe {
    Rc::increment_strong_count(pointer);
    Rc::from_raw(pointer)
  };
  if message == WM_COMMAND
    && (wparam.0 >> 16) as u16 as u32 == THBN_CLICKED
    && let Some(command) = command_of(wparam.0 as u16)
  {
    let _ = window.events.send(SystemEvent::Command(command));
    return LRESULT(0);
  }
  if message == WM_NCDESTROY {
    window.buttons.close();
    // SAFETY: removes the subclass set by `install`; only the call that removes it gives its reference back.
    unsafe {
      if RemoveWindowSubclass(handle, Some(subclass_proc), id).as_bool() {
        Rc::decrement_strong_count(pointer);
      }
    }
  }
  // SAFETY: the rest of the chain, with the received arguments.
  let result = unsafe { DefSubclassProc(handle, message, wparam, lparam) };
  // After the rest of the chain: the window then has its new scale.
  if window.created != 0 && message == window.created {
    window.button_created();
  } else if matches!(
    message,
    WM_SETTINGCHANGE | WM_SYSCOLORCHANGE | WM_DPICHANGED
  ) {
    window.follow_look();
  }
  result
}

/// Buttons under the taskbar preview of one window.
pub struct Taskbar(Rc<Window>);

impl Taskbar {
  /// To call on the thread of the window `hwnd`. `None`: no button, the reason is in the log.
  #[must_use]
  pub fn install(hwnd: isize, events: UnboundedSender<SystemEvent>) -> Option<Self> {
    if hwnd == 0 {
      return None;
    }
    let handle = HWND(hwnd as *mut c_void);
    // SAFETY: static nul-terminated name.
    let created = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    // Riff run as administrator: Explorer has fewer rights and its messages would be dropped.
    for message in [created, WM_COMMAND] {
      if message != 0 {
        // SAFETY: changes the filter of this window only, no pointer passed.
        let _ = unsafe { ChangeWindowMessageFilterEx(handle, message, MSGFLT_ALLOW, None) };
      }
    }
    let (size, color) = look(handle);
    let window = Rc::new(Window {
      handle,
      created,
      events,
      buttons: Buttons::default(),
      icons: Rc::new(RefCell::new(Rc::new(Icons::new(size, color)))),
      _com: Com::join(),
    });
    let data = Rc::into_raw(Rc::clone(&window));
    // SAFETY: the procedure matches `SUBCLASSPROC` and `data` stays valid until the subclass is removed.
    let set = unsafe {
      SetWindowSubclass(handle, Some(subclass_proc), SUBCLASS_ID, data as usize).as_bool()
    };
    if !set {
      // SAFETY: refused: nothing else holds this reference.
      unsafe { drop(Rc::from_raw(data)) };
      tracing::warn!("taskbar buttons unavailable: the window refused the procedure");
      return None;
    }
    // The taskbar button may be there already.
    window.button_created();
    Some(Self(window))
  }

  /// Shows `state`; nothing is done if it is the one already shown.
  pub fn show(&self, state: State) {
    self.0.buttons.show(state);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::system::Command;
  use crate::system::taskbar::{NEXT, PREVIOUS, TOGGLE};
  use std::cell::RefCell;
  use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
  use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, RECT, WPARAM};
  use windows::Win32::UI::Shell::{
    DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass, THBN_CLICKED,
  };
  use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, RegisterWindowMessageW, SendMessageW, WM_COMMAND,
    WM_DPICHANGED, WM_SETTINGCHANGE, WM_SYSCOLORCHANGE, WS_OVERLAPPED,
  };
  use windows::core::w;

  thread_local! {
    /// Commands that went past the taskbar procedure to the one below it.
    static BELOW: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
  }

  unsafe extern "system" fn below(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
  ) -> LRESULT {
    if message == WM_COMMAND {
      BELOW.with_borrow_mut(|seen| seen.push(wparam.0));
    }
    // SAFETY: the next procedure of the chain, with the received arguments.
    unsafe { DefSubclassProc(window, message, wparam, lparam) }
  }

  /// Top-level window never shown, with a procedure that records what reaches it.
  struct Hidden(HWND);

  impl Hidden {
    fn new() -> Self {
      // SAFETY: window of a system class, local to the test thread, destroyed in `Drop`.
      unsafe {
        let window = CreateWindowExW(
          Default::default(),
          w!("STATIC"),
          w!("Riff test"),
          WS_OVERLAPPED,
          0,
          0,
          0,
          0,
          None,
          None,
          None,
          None,
        )
        .expect("test window");
        assert!(SetWindowSubclass(window, Some(below), 1, 0).as_bool());
        Self(window)
      }
    }

    fn handle(&self) -> isize {
      self.0.0 as isize
    }

    fn send(&self, message: u32, wparam: usize, lparam: isize) {
      // SAFETY: window of this thread; the pointers passed live during the call.
      unsafe { SendMessageW(self.0, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) };
    }

    fn click(&self, code: u32, id: u16) {
      self.send(WM_COMMAND, (code as usize) << 16 | usize::from(id), 0);
    }
  }

  impl Drop for Hidden {
    fn drop(&mut self) {
      // SAFETY: window and subclass created by `new` on this thread; both calls fail harmlessly if already gone.
      unsafe {
        let _ = RemoveWindowSubclass(self.0, Some(below), 1);
        let _ = DestroyWindow(self.0);
      }
    }
  }

  fn installed(window: &Hidden) -> (Taskbar, UnboundedReceiver<SystemEvent>) {
    let (events, received) = unbounded_channel();
    let taskbar = Taskbar::install(window.handle(), events).expect("subclass set");
    BELOW.with_borrow_mut(Vec::clear);
    (taskbar, received)
  }

  #[test]
  fn a_click_on_a_button_sends_its_command() {
    let window = Hidden::new();
    let (_taskbar, mut received) = installed(&window);
    for (id, command) in [
      (PREVIOUS, Command::Previous),
      (TOGGLE, Command::Toggle),
      (NEXT, Command::Next),
    ] {
      window.click(THBN_CLICKED, id);
      assert_eq!(received.try_recv(), Ok(SystemEvent::Command(command)));
    }
    assert!(BELOW.with_borrow(Vec::is_empty));
  }

  #[test]
  fn a_foreign_command_is_passed_on() {
    let window = Hidden::new();
    let (_taskbar, mut received) = installed(&window);
    window.click(0, TOGGLE);
    window.click(THBN_CLICKED, 7);
    assert!(received.try_recv().is_err());
    assert_eq!(BELOW.with_borrow(Vec::len), 2);
  }

  #[test]
  fn a_click_with_nobody_listening_is_lost_and_nothing_else() {
    let window = Hidden::new();
    let (_taskbar, received) = installed(&window);
    drop(received);
    window.click(THBN_CLICKED, NEXT);
  }

  #[test]
  fn creation_and_theme_messages_are_survived() {
    let window = Hidden::new();
    let (taskbar, mut received) = installed(&window);
    // SAFETY: static nul-terminated name.
    let created = unsafe { RegisterWindowMessageW(w!("TaskbarButtonCreated")) };
    let rect = RECT::default();
    taskbar.show(State {
      playing: true,
      loaded: true,
      labels: ["a".into(), "b".into(), "c".into()],
    });
    for _ in 0..2 {
      window.send(created, 0, 0);
      window.send(WM_SETTINGCHANGE, 0, 0);
      window.send(WM_SYSCOLORCHANGE, 0, 0);
      window.send(
        WM_DPICHANGED,
        0x0060_0060,
        std::ptr::from_ref(&rect) as isize,
      );
    }
    assert!(received.try_recv().is_err());
  }

  #[test]
  fn destroying_the_window_gives_the_shared_memory_back_once() {
    let window = Hidden::new();
    let (taskbar, _received) = installed(&window);
    assert_eq!(Rc::strong_count(&taskbar.0), 2);
    // SAFETY: window of this thread.
    unsafe { DestroyWindow(window.0) }.expect("destroyed");
    assert_eq!(Rc::strong_count(&taskbar.0), 1);
    taskbar.show(State::default());
  }

  #[test]
  fn a_window_that_does_not_exist_gets_no_button() {
    let (events, _received) = unbounded_channel();
    assert!(Taskbar::install(0, events.clone()).is_none());
    assert!(Taskbar::install(0x0BAD_F00D, events).is_none());
  }

  #[test]
  fn every_shape_becomes_an_icon_at_every_size() {
    for size in [16, 20, 24, 32] {
      assert!(Icons::new(size, [255; 3]).complete(), "{size}");
    }
  }
}
