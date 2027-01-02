//! Event-driven Windows default audio output watcher (`IMMNotificationClient`).
//! Zero background threads, zero polling, zero extra crates — posts a single Win32 message
//! only when Windows actually switches the default render device (e.g. headphones plugged/unplugged).

use std::ffi::c_void;
use std::ptr;
use std::sync::atomic::{AtomicU32, Ordering};
use windows::core::{IUnknown, IUnknown_Vtbl, Interface, GUID, HRESULT, PCWSTR};
use windows::Win32::Foundation::{
    E_NOINTERFACE, HWND, LPARAM, PROPERTYKEY, S_OK, WPARAM,
};
use windows::Win32::Media::Audio::{
    eRender, IMMDeviceEnumerator, IMMNotificationClient, IMMNotificationClient_Vtbl,
    MMDeviceEnumerator, DEVICE_STATE, EDataFlow, ERole,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

#[repr(C)]
struct NotifyClientObj {
    vtbl: *const IMMNotificationClient_Vtbl,
    ref_count: AtomicU32,
    hwnd_raw: isize,
    msg_id: u32,
}

static VTBL: IMMNotificationClient_Vtbl = IMMNotificationClient_Vtbl {
    base__: IUnknown_Vtbl {
        QueryInterface: query_interface,
        AddRef: add_ref,
        Release: release,
    },
    OnDeviceStateChanged: on_device_state_changed,
    OnDeviceAdded: on_device_added,
    OnDeviceRemoved: on_device_removed,
    OnDefaultDeviceChanged: on_default_device_changed,
    OnPropertyValueChanged: on_property_value_changed,
};

unsafe extern "system" fn query_interface(
    this: *mut c_void,
    iid: *const GUID,
    interface: *mut *mut c_void,
) -> HRESULT {
    if interface.is_null() || iid.is_null() {
        return E_NOINTERFACE;
    }
    let id = &*iid;
    if *id == IUnknown::IID || *id == IMMNotificationClient::IID {
        *interface = this;
        add_ref(this);
        S_OK
    } else {
        *interface = ptr::null_mut();
        E_NOINTERFACE
    }
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    let obj = &*(this as *const NotifyClientObj);
    obj.ref_count.fetch_add(1, Ordering::Relaxed) + 1
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    let obj = &*(this as *const NotifyClientObj);
    let prev = obj.ref_count.fetch_sub(1, Ordering::Release);
    if prev == 1 {
        std::sync::atomic::fence(Ordering::Acquire);
        drop(Box::from_raw(this as *mut NotifyClientObj));
    }
    prev - 1
}

unsafe extern "system" fn on_device_state_changed(
    _this: *mut c_void,
    _id: PCWSTR,
    _state: DEVICE_STATE,
) -> HRESULT {
    S_OK
}

unsafe extern "system" fn on_device_added(_this: *mut c_void, _id: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn on_device_removed(_this: *mut c_void, _id: PCWSTR) -> HRESULT {
    S_OK
}

unsafe extern "system" fn on_default_device_changed(
    this: *mut c_void,
    flow: EDataFlow,
    role: ERole,
    _default_device_id: PCWSTR,
) -> HRESULT {
    if flow == eRender && role == windows::Win32::Media::Audio::eConsole {
        let obj = &*(this as *const NotifyClientObj);
        let _ = PostMessageW(
            Some(HWND(obj.hwnd_raw as *mut _)),
            obj.msg_id,
            WPARAM(0),
            LPARAM(0),
        );
    }
    S_OK
}

unsafe extern "system" fn on_property_value_changed(
    _this: *mut c_void,
    _id: PCWSTR,
    _key: PROPERTYKEY,
) -> HRESULT {
    S_OK
}

pub struct AudioDeviceWatcher {
    enumerator: Option<IMMDeviceEnumerator>,
    client: Option<IMMNotificationClient>,
}

impl AudioDeviceWatcher {
    pub fn new() -> Self {
        Self {
            enumerator: None,
            client: None,
        }
    }

    pub fn install(&mut self, hwnd: HWND, msg_id: u32) -> bool {
        if self.enumerator.is_some() {
            return true;
        }
        unsafe {
            let Ok(enumerator): windows::core::Result<IMMDeviceEnumerator> =
                CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
            else {
                return false;
            };
            let raw = Box::into_raw(Box::new(NotifyClientObj {
                vtbl: &VTBL,
                ref_count: AtomicU32::new(1),
                hwnd_raw: hwnd.0 as isize,
                msg_id,
            })) as *mut c_void;
            let client = IMMNotificationClient::from_raw(raw);
            if enumerator.RegisterEndpointNotificationCallback(&client).is_err() {
                return false;
            }
            self.enumerator = Some(enumerator);
            self.client = Some(client);
            true
        }
    }

    pub fn uninstall(&mut self) {
        if let (Some(enumerator), Some(client)) = (self.enumerator.take(), self.client.take()) {
            unsafe {
                let _ = enumerator.UnregisterEndpointNotificationCallback(&client);
            }
        }
    }
}

impl Drop for AudioDeviceWatcher {
    fn drop(&mut self) {
        self.uninstall();
    }
}
