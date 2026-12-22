//! Is any network connected? Read from the system, no request is sent.

/// `false` only when Windows says nothing is connected. Every error and every other system count as online:
/// "connected without internet" is wrong behind some proxies.
#[must_use]
pub fn is_online() -> bool {
  #[cfg(windows)]
  {
    connectivity().is_none_or(|state| state != 0)
  }
  #[cfg(not(windows))]
  {
    true
  }
}

/// `NLM_CONNECTIVITY` flags, 0 when disconnected.
#[cfg(windows)]
fn connectivity() -> Option<i32> {
  use windows::Win32::Networking::NetworkListManager::{INetworkListManager, NetworkListManager};
  use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
  };

  // SAFETY: COM is initialised and released on this thread. The interface is dropped before `CoUninitialize`, which
  // only runs after a successful `CoInitializeEx` (S_OK or S_FALSE).
  unsafe {
    let initialised = CoInitializeEx(None, COINIT_MULTITHREADED).is_ok();
    let state = CoCreateInstance::<_, INetworkListManager>(&NetworkListManager, None, CLSCTX_ALL)
      .and_then(|manager| manager.GetConnectivity())
      .ok()
      .map(|state| state.0);
    if initialised {
      CoUninitialize();
    }
    state
  }
}
