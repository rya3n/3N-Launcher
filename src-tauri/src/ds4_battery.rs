//! Reads DualShock 4 (v1 `054C:05C4` & v2 `054C:09CC`, Bluetooth & USB)
//! battery level and charging state directly over Windows HID so DS4 controllers
//! show up in the PS5 startup battery toast, Quick Menu Accessories icon/panel,
//! Welcome Hub battery ring, and Settings › Accessories › Controllers.
//!
//! Never modifies `main/native/syshelper.cs` and never keeps HID handles open
//! between polls. All reads use bounded overlapped I/O with safe cancellation.

use crate::bt_keepalive::build_ds4_bt_keepalive;
use serde_json::{json, Map, Value};
use std::{
    ffi::c_void,
    mem::size_of,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tauri::AppHandle;

const POLL_ACTIVE: Duration = Duration::from_secs(5);
const POLL_IDLE_NONE: Duration = Duration::from_secs(20);
const POLL_ASLEEP: Duration = Duration::from_secs(30);

fn next_poll_interval(has_ds4: bool, asleep: bool, overlay_visible: bool) -> Duration {
    if asleep && !overlay_visible {
        POLL_ASLEEP
    } else if has_ds4 {
        POLL_ACTIVE
    } else {
        POLL_IDLE_NONE
    }
}
const INITIAL_READ_TIMEOUT_MS: u32 = 300;
const FOLLOWUP_READ_TIMEOUT_MS: u32 = 150;
const WRITE_TIMEOUT_MS: u32 = 200;

const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: u32 = 997;
const WAIT_OBJECT_0: u32 = 0;
const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Guid {
    data1: u32,
    data2: u16,
    data3: u16,
    data4: [u8; 8],
}

#[repr(C)]
struct SpDeviceInterfaceData {
    cb_size: u32,
    interface_class_guid: Guid,
    flags: u32,
    reserved: usize,
}

#[repr(C)]
struct HidpCaps {
    usage: u16,
    usage_page: u16,
    input_report_byte_length: u16,
    output_report_byte_length: u16,
    feature_report_byte_length: u16,
    reserved: [u16; 17],
    number_link_collection_nodes: u16,
    number_input_button_caps: u16,
    number_input_value_caps: u16,
    number_input_data_indices: u16,
    number_output_button_caps: u16,
    number_output_value_caps: u16,
    number_output_data_indices: u16,
    number_feature_button_caps: u16,
    number_feature_value_caps: u16,
    number_feature_data_indices: u16,
}

#[repr(C)]
struct Overlapped {
    internal: usize,
    internal_high: usize,
    offset: u32,
    offset_high: u32,
    h_event: *mut c_void,
}

#[link(name = "kernel32")]
extern "system" {
    fn CreateFileW(
        file_name: *const u16,
        desired_access: u32,
        share_mode: u32,
        security_attributes: *mut c_void,
        creation_disposition: u32,
        flags_and_attributes: u32,
        template_file: *mut c_void,
    ) -> *mut c_void;
    fn CreateEventW(
        event_attributes: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> isize;
    fn ReadFile(
        file: *mut c_void,
        buffer: *mut u8,
        bytes_to_read: u32,
        bytes_read: *mut u32,
        overlapped: *mut Overlapped,
    ) -> i32;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const u8,
        bytes_to_write: u32,
        bytes_written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn GetOverlappedResult(
        file: *mut c_void,
        overlapped: *mut Overlapped,
        number_of_bytes_transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(file: *mut c_void, overlapped: *mut Overlapped) -> i32;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
}

#[link(name = "hid")]
extern "system" {
    fn HidD_GetHidGuid(hid_guid: *mut Guid);
    fn HidD_GetPreparsedData(hid_device_object: *mut c_void, preparsed_data: *mut *mut c_void) -> u8;
    fn HidD_FreePreparsedData(preparsed_data: *mut c_void) -> u8;
    fn HidP_GetCaps(preparsed_data: *mut c_void, capabilities: *mut HidpCaps) -> i32;
    fn HidD_GetFeature(hid_device_object: *mut c_void, report_buffer: *mut u8, report_buffer_length: u32) -> u8;
}

#[link(name = "setupapi")]
extern "system" {
    fn SetupDiGetClassDevsW(
        class_guid: *const Guid,
        enumerator: *const u16,
        hwnd_parent: *mut c_void,
        flags: u32,
    ) -> *mut c_void;
    fn SetupDiEnumDeviceInterfaces(
        device_info_set: *mut c_void,
        device_info_data: *mut c_void,
        interface_class_guid: *const Guid,
        member_index: u32,
        device_interface_data: *mut SpDeviceInterfaceData,
    ) -> i32;
    fn SetupDiGetDeviceInterfaceDetailW(
        device_info_set: *mut c_void,
        device_interface_data: *mut SpDeviceInterfaceData,
        device_interface_detail_data: *mut c_void,
        device_interface_detail_data_size: u32,
        required_size: *mut u32,
        device_info_data: *mut c_void,
    ) -> i32;
    fn SetupDiDestroyDeviceInfoList(device_info_set: *mut c_void) -> i32;
}

/* ---------------- Pure helpers (unit tested) ---------------- */

/// Classifies a Windows HID device interface path as a real DualShock 4
/// (`Some(true)` = Bluetooth, `Some(false)` = USB). Rejects DualSense, Xbox,
/// and virtual software pads.
pub(crate) fn classify_ds4_path(path: &str) -> Option<bool> {
    let lower = path.to_ascii_lowercase();
    if ["usbip", "viiper", "vigem", "\\root\\", "#root#"]
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return None;
    }
    let has_sony_vid =
        lower.contains("vid_054c") || lower.contains("vid&0002054c") || lower.contains("vid&054c");
    if !has_sony_vid {
        return None;
    }
    let is_ds4 = ["pid_05c4", "pid&05c4", "pid_09cc", "pid&09cc"]
        .iter()
        .any(|pid| lower.contains(pid));
    if !is_ds4 {
        return None;
    }
    Some(lower.contains("{00001124"))
}

/// Decodes the DualShock 4 battery/cable status byte (USB report `0x01` offset 30,
/// Bluetooth report `0x11` offset 32) matching Linux `hid-playstation.c`.
pub(crate) fn decode_ds4_battery_byte(status: u8) -> (Option<u8>, &'static str) {
    let cable = (status & 0x10) != 0;
    let raw = status & 0x0F;
    if cable {
        if raw == 10 || raw == 11 {
            (Some(100), "full")
        } else if raw < 10 {
            (Some((raw * 10 + 5).min(95)), "charging")
        } else {
            (None, "unknown")
        }
    } else if raw <= 10 {
        (Some((raw * 10 + 5).min(100)), "discharging")
    } else {
        (None, "unknown")
    }
}

/// Parses a DS4 input report for battery data. Explicitly ignores Bluetooth
/// Simple Mode (`0x01`) reports because they are zero-padded and contain no
/// battery byte.
pub(crate) fn parse_ds4_input_report(
    buf: &[u8],
    is_bluetooth: bool,
) -> Option<(Option<u8>, &'static str)> {
    if !is_bluetooth && buf.len() >= 31 && buf[0] == 0x01 {
        Some(decode_ds4_battery_byte(buf[30]))
    } else if is_bluetooth && buf.len() >= 33 && buf[0] == 0x11 {
        Some(decode_ds4_battery_byte(buf[32]))
    } else {
        None
    }
}

/* ---------------- Safe overlapped Win32 HID reading ---------------- */

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn enumerate_ds4_paths() -> Vec<(String, bool)> {
    let mut pads = Vec::new();
    let invalid = -1isize as *mut c_void;
    unsafe {
        let mut hid_guid = Guid::default();
        HidD_GetHidGuid(&mut hid_guid);
        let set = SetupDiGetClassDevsW(
            &hid_guid,
            ptr::null(),
            ptr::null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        );
        if set.is_null() || set == invalid {
            return pads;
        }
        let mut index = 0u32;
        loop {
            let mut if_data = SpDeviceInterfaceData {
                cb_size: size_of::<SpDeviceInterfaceData>() as u32,
                interface_class_guid: Guid::default(),
                flags: 0,
                reserved: 0,
            };
            if SetupDiEnumDeviceInterfaces(set, ptr::null_mut(), &hid_guid, index, &mut if_data) == 0
            {
                break;
            }
            index += 1;
            let mut required = 0u32;
            SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut if_data,
                ptr::null_mut(),
                0,
                &mut required,
                ptr::null_mut(),
            );
            if required < 6 || required > 8192 {
                continue;
            }
            let mut buf = vec![0u8; required as usize];
            let detail_cb_size: u32 = if size_of::<usize>() == 8 { 8 } else { 6 };
            buf[0..4].copy_from_slice(&detail_cb_size.to_le_bytes());
            if SetupDiGetDeviceInterfaceDetailW(
                set,
                &mut if_data,
                buf.as_mut_ptr() as *mut c_void,
                required,
                &mut required,
                ptr::null_mut(),
            ) == 0
            {
                continue;
            }
            let wide: Vec<u16> = buf[4..]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&ch| ch != 0)
                .collect();
            let path = String::from_utf16_lossy(&wide);
            if let Some(is_bt) = classify_ds4_path(&path) {
                pads.push((path, is_bt));
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    pads
}

unsafe fn read_report_timeout(handle: *mut c_void, buf: &mut [u8], timeout_ms: u32) -> Option<usize> {
    let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
    if event == 0 {
        return None;
    }
    let mut ov = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        h_event: event as *mut c_void,
    };
    let mut transferred = 0u32;
    let ok = ReadFile(
        handle,
        buf.as_mut_ptr(),
        buf.len() as u32,
        &mut transferred,
        &mut ov,
    );
    let result = if ok != 0 {
        Some(transferred as usize)
    } else if GetLastError() == ERROR_IO_PENDING {
        match WaitForSingleObject(event, timeout_ms) {
            WAIT_OBJECT_0 => {
                if GetOverlappedResult(handle, &mut ov, &mut transferred, 0) != 0 {
                    Some(transferred as usize)
                } else {
                    None
                }
            }
            _ => {
                let _ = CancelIoEx(handle, &mut ov);
                let _ = GetOverlappedResult(handle, &mut ov, &mut transferred, 1);
                None
            }
        }
    } else {
        None
    };
    CloseHandle(event as *mut c_void);
    result
}

unsafe fn write_report_timeout(handle: *mut c_void, buf: &[u8], timeout_ms: u32) -> bool {
    let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
    if event == 0 {
        return false;
    }
    let mut ov = Overlapped {
        internal: 0,
        internal_high: 0,
        offset: 0,
        offset_high: 0,
        h_event: event as *mut c_void,
    };
    let mut transferred = 0u32;
    let ok = WriteFile(
        handle,
        buf.as_ptr(),
        buf.len() as u32,
        &mut transferred,
        &mut ov as *mut Overlapped as *mut c_void,
    );
    let success = if ok != 0 {
        true
    } else if GetLastError() == ERROR_IO_PENDING {
        match WaitForSingleObject(event, timeout_ms) {
            WAIT_OBJECT_0 => GetOverlappedResult(handle, &mut ov, &mut transferred, 0) != 0,
            _ => {
                let _ = CancelIoEx(handle, &mut ov);
                let _ = GetOverlappedResult(handle, &mut ov, &mut transferred, 1);
                false
            }
        }
    } else {
        false
    };
    CloseHandle(event as *mut c_void);
    success
}

fn build_pad_json(path: &str, is_bluetooth: bool, battery: Option<u8>, power: &str) -> Value {
    let mut map = Map::new();
    map.insert("path".into(), json!(path));
    map.insert("model".into(), json!("dualshock4"));
    map.insert("name".into(), json!("DualShock 4 Wireless Controller"));
    map.insert(
        "connection".into(),
        json!(if is_bluetooth { "bluetooth" } else { "usb" }),
    );
    if let Some(pct) = battery {
        map.insert("battery".into(), json!(pct));
    }
    map.insert("power".into(), json!(power));
    Value::Object(map)
}

fn read_ds4_pad(path: &str, is_bluetooth: bool) -> Option<Value> {
    let wide = to_wide_null(path);
    let invalid = -1isize as *mut c_void;
    unsafe {
        let mut can_write = true;
        let mut handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        );
        if handle.is_null() || handle == invalid {
            can_write = false;
            handle = CreateFileW(
                wide.as_ptr(),
                GENERIC_READ,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                ptr::null_mut(),
            );
        }
        if handle.is_null() || handle == invalid {
            return None;
        }

        let mut pre: *mut c_void = ptr::null_mut();
        let mut caps_ok = false;
        let mut input_len = 0usize;
        let mut output_len = 0usize;
        let mut feature_len = 0usize;
        if HidD_GetPreparsedData(handle, &mut pre) != 0 && !pre.is_null() {
            let mut caps = HidpCaps {
                usage: 0,
                usage_page: 0,
                input_report_byte_length: 0,
                output_report_byte_length: 0,
                feature_report_byte_length: 0,
                reserved: [0; 17],
                number_link_collection_nodes: 0,
                number_input_button_caps: 0,
                number_input_value_caps: 0,
                number_input_data_indices: 0,
                number_output_button_caps: 0,
                number_output_value_caps: 0,
                number_output_data_indices: 0,
                number_feature_button_caps: 0,
                number_feature_value_caps: 0,
                number_feature_data_indices: 0,
            };
            if HidP_GetCaps(pre, &mut caps) == HIDP_STATUS_SUCCESS {
                caps_ok = caps.usage_page == 0x0001
                    && caps.usage == 0x0005
                    && caps.input_report_byte_length >= 32;
                input_len = caps.input_report_byte_length as usize;
                output_len = caps.output_report_byte_length as usize;
                feature_len = caps.feature_report_byte_length as usize;
            }
            HidD_FreePreparsedData(pre);
        }
        if !caps_ok {
            CloseHandle(handle);
            return None;
        }

        let mut buf = vec![0u8; input_len.max(78)];
        let mut parsed: Option<(Option<u8>, &'static str)> = None;

        if let Some(n) = read_report_timeout(handle, &mut buf, INITIAL_READ_TIMEOUT_MS) {
            parsed = parse_ds4_input_report(&buf[..n], is_bluetooth);
            // Switch Bluetooth Simple Mode (0x01) -> full report mode (0x11).
            // Use a dedicated synchronous handle because HidD_GetFeature passes lpOverlapped = NULL.
            if parsed.is_none() && is_bluetooth && n > 0 && buf[0] == 0x01 {
                let mut sync_h = CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    ptr::null_mut(),
                    OPEN_EXISTING,
                    0,
                    ptr::null_mut(),
                );
                if sync_h.is_null() || sync_h == invalid {
                    sync_h = CreateFileW(
                        wide.as_ptr(),
                        0,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        ptr::null_mut(),
                        OPEN_EXISTING,
                        0,
                        ptr::null_mut(),
                    );
                }
                if !sync_h.is_null() && sync_h != invalid {
                    let mut feat = vec![0u8; feature_len.max(64)];
                    feat[0] = 0x02;
                    let _ = HidD_GetFeature(sync_h, feat.as_mut_ptr(), feat.len() as u32);
                    CloseHandle(sync_h);
                }
                let mut sent_keepalive = false;
                for attempt in 0..5 {
                    let Some(m) =
                        read_report_timeout(handle, &mut buf, FOLLOWUP_READ_TIMEOUT_MS)
                    else {
                        break;
                    };
                    if let Some(info) = parse_ds4_input_report(&buf[..m], true) {
                        parsed = Some(info);
                        break;
                    }
                    if attempt == 0 && !sent_keepalive && can_write && output_len >= 78 && m > 0 && buf[0] == 0x01 {
                        let report = build_ds4_bt_keepalive(output_len);
                        let _ = write_report_timeout(handle, &report, WRITE_TIMEOUT_MS);
                        sent_keepalive = true;
                    }
                }
            }
        }

        CloseHandle(handle);

        let (battery, power) = parsed.unwrap_or((None, "unknown"));
        Some(build_pad_json(path, is_bluetooth, battery, power))
    }
}

pub fn poll_ds4_pads() -> Vec<Value> {
    let mut out = Vec::new();
    for (path, is_bt) in enumerate_ds4_paths() {
        if let Some(pad) = read_ds4_pad(&path, is_bt) {
            out.push(pad);
        }
    }
    out
}

/* ---------------- Lightweight background poller ---------------- */

struct WorkerState {
    app: Option<AppHandle>,
    handle: Option<JoinHandle<()>>,
}

struct Worker {
    stop: AtomicBool,
    wake: Condvar,
    state: Mutex<WorkerState>,
}

static WORKER: OnceLock<Arc<Worker>> = OnceLock::new();

fn worker() -> &'static Arc<Worker> {
    WORKER.get_or_init(|| {
        Arc::new(Worker {
            stop: AtomicBool::new(false),
            wake: Condvar::new(),
            state: Mutex::new(WorkerState {
                app: None,
                handle: None,
            }),
        })
    })
}

fn worker_loop(w: Arc<Worker>) {
    loop {
        let app_opt = {
            let st = w.state.lock().unwrap();
            if w.stop.load(Ordering::SeqCst) {
                break;
            }
            st.app.clone()
        };
        let mut wait = POLL_IDLE_NONE;
        if let Some(app) = app_opt {
            let pads = poll_ds4_pads();
            let has_ds4 = !pads.is_empty();
            crate::controller::set_ds4_pads(&app, pads);
            wait = next_poll_interval(has_ds4, crate::games::asleep(&app), crate::overlay::visible(&app));
        }
        let st = w.state.lock().unwrap();
        if w.stop.load(Ordering::SeqCst) {
            break;
        }
        let _ = w.wake.wait_timeout(st, wait).unwrap();
    }
}

pub fn wake() {
    if let Some(w) = WORKER.get() {
        let _st = w.state.lock().unwrap();
        w.wake.notify_all();
    }
}

pub fn start(app: &AppHandle) {
    let w = worker();
    let mut st = w.state.lock().unwrap();
    w.stop.store(false, Ordering::SeqCst);
    st.app = Some(app.clone());
    if st.handle.is_none() {
        let w_clone = Arc::clone(w);
        st.handle = thread::Builder::new()
            .name("ds4-battery".into())
            .stack_size(256 * 1024)
            .spawn(move || worker_loop(w_clone))
            .ok();
    }
    w.wake.notify_all();
}

pub async fn refresh_now(app: &AppHandle) {
    let pads = tokio::task::spawn_blocking(poll_ds4_pads)
        .await
        .unwrap_or_default();
    crate::controller::set_ds4_pads(app, pads);
}

pub fn stop() {
    let Some(w) = WORKER.get() else {
        return;
    };
    let handle = {
        let mut st = w.state.lock().unwrap();
        w.stop.store(true, Ordering::SeqCst);
        w.wake.notify_all();
        st.handle.take()
    };
    if let Some(h) = handle {
        let _ = h.join();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_ds4_path_filters_correctly() {
        let ds4_v2_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#a&335d3682&37&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4_v1_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&05c4#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4_v2_usb = r"\\?\hid#vid_054c&pid_09cc#6&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4_v1_usb = r"\\?\hid#vid_054c&pid_05c4#6&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let dualsense_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let dualsense_usb = r"\\?\hid#vid_054c&pid_0ce6#6&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let virtual_vigem = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#vigem&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let virtual_viiper = r"\\?\hid#vid_054c&pid_09cc#viiper&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let virtual_root = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&05c4#root#0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let xbox_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002045e_pid&0b13#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";

        assert_eq!(classify_ds4_path(ds4_v2_bt), Some(true));
        assert_eq!(classify_ds4_path(ds4_v1_bt), Some(true));
        assert_eq!(classify_ds4_path(ds4_v2_usb), Some(false));
        assert_eq!(classify_ds4_path(ds4_v1_usb), Some(false));
        assert_eq!(classify_ds4_path(dualsense_bt), None);
        assert_eq!(classify_ds4_path(dualsense_usb), None);
        assert_eq!(classify_ds4_path(virtual_vigem), None);
        assert_eq!(classify_ds4_path(virtual_viiper), None);
        assert_eq!(classify_ds4_path(virtual_root), None);
        assert_eq!(classify_ds4_path(xbox_bt), None);
    }

    #[test]
    fn decode_ds4_battery_byte_matches_spec() {
        // Discharging (cable bit 0x10 = 0)
        assert_eq!(decode_ds4_battery_byte(0), (Some(5), "discharging"));
        assert_eq!(decode_ds4_battery_byte(8), (Some(85), "discharging"));
        assert_eq!(decode_ds4_battery_byte(10), (Some(100), "discharging"));
        assert_eq!(decode_ds4_battery_byte(12), (None, "unknown"));

        // Charging / Full (cable bit 0x10 = 1)
        assert_eq!(decode_ds4_battery_byte(0x10), (Some(5), "charging"));
        assert_eq!(decode_ds4_battery_byte(0x15), (Some(55), "charging"));
        assert_eq!(decode_ds4_battery_byte(0x19), (Some(95), "charging"));
        assert_eq!(decode_ds4_battery_byte(0x1A), (Some(100), "full"));
        assert_eq!(decode_ds4_battery_byte(0x1B), (Some(100), "full"));
        assert_eq!(decode_ds4_battery_byte(0x1F), (None, "unknown"));
    }

    #[test]
    fn parse_ds4_input_report_handles_usb_bt_and_simple_mode() {
        let mut usb = vec![0u8; 64];
        usb[0] = 0x01;
        usb[30] = 0x15; // 55% charging
        assert_eq!(parse_ds4_input_report(&usb, false), Some((Some(55), "charging")));

        let mut bt = vec![0u8; 78];
        bt[0] = 0x11;
        bt[32] = 0x08; // 85% discharging
        assert_eq!(parse_ds4_input_report(&bt, true), Some((Some(85), "discharging")));

        // Bluetooth Simple Mode (0x01) must NEVER be decoded as 0%/5%.
        let mut bt_simple = vec![0u8; 78];
        bt_simple[0] = 0x01;
        bt_simple[30] = 0x00;
        bt_simple[32] = 0x00;
        assert_eq!(parse_ds4_input_report(&bt_simple, true), None);

        // Short buffers are safely rejected.
        assert_eq!(parse_ds4_input_report(&usb[..20], false), None);
        assert_eq!(parse_ds4_input_report(&bt[..32], true), None);
    }

    #[test]
    fn adaptive_poll_interval_scales_with_activity() {
        assert_eq!(next_poll_interval(true, false, false), POLL_ACTIVE);
        assert_eq!(next_poll_interval(false, false, false), POLL_IDLE_NONE);
        assert_eq!(next_poll_interval(true, true, false), POLL_ASLEEP);
        assert_eq!(next_poll_interval(false, true, false), POLL_ASLEEP);
        assert_eq!(next_poll_interval(true, true, true), POLL_ACTIVE);
        assert_eq!(next_poll_interval(false, true, true), POLL_IDLE_NONE);
    }
}
