//! Prevents Bluetooth controllers from idling out or being put to sleep by
//! Windows while the launcher or a launched game/cloud session is active.
//!
//! Responsibilities:
//! 1. Holds `SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED)` on a
//!    dedicated OS thread (Windows wake locks are per-thread) whenever a
//!    Bluetooth PlayStation controller, XInput controller, or game/cloud
//!    session is active and `keepControllerAwake` is enabled.
//! 2. Periodically sends a silent no-op HID output report (`0x11` for DS4,
//!    `0x31` for DualSense) with `valid_flag0 = 0`, `valid_flag1 = 0`, and
//!    `audio = 0` over Bluetooth every 25 seconds so lightbar, rumble, and
//!    adaptive triggers are never disturbed while keeping the BT link active.
//!    Skipped for DualSense while `syshelper.exe` passthrough owns its output.
//! 3. Inspects and (with UAC elevation on user request) disables Windows USB
//!    Selective Suspend and Bluetooth/HID/USB Root Hub power management.

use crate::{launcher, setting};
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
use serde_json::{json, Value};
use std::{
    ffi::c_void,
    mem::size_of,
    os::windows::process::CommandExt,
    process::Command,
    ptr,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Condvar, Mutex, OnceLock,
    },
    thread::{self, JoinHandle},
    time::Duration,
};
use tauri::AppHandle;

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(25);

const ES_CONTINUOUS: u32 = 0x8000_0000;
const ES_SYSTEM_REQUIRED: u32 = 0x0000_0001;

const DIGCF_PRESENT: u32 = 0x0000_0002;
const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0100_u32.wrapping_shr(4); // 0x0000_0010

const GENERIC_WRITE: u32 = 0x4000_0000;
const FILE_SHARE_READ: u32 = 0x0000_0001;
const FILE_SHARE_WRITE: u32 = 0x0000_0002;
const OPEN_EXISTING: u32 = 3;
const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
const ERROR_IO_PENDING: u32 = 997;
const WAIT_OBJECT_0: u32 = 0;
const BT_WRITE_TIMEOUT_MS: u32 = 250;
const HIDP_STATUS_SUCCESS: i32 = 0x0011_0000;

const USB_SUBGROUP_GUID: &str = "2a737441-1930-4402-8d77-b2bebba308a3";
const USB_SELECTIVE_SUSPEND_GUID: &str = "48e6b7a6-50f5-4782-a5d4-53bb8f07e226";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PsBtKind {
    DualShock4,
    DualSense,
}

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
#[derive(Default)]
struct XInputGamepad {
    buttons: u16,
    left_trigger: u8,
    right_trigger: u8,
    thumb_lx: i16,
    thumb_ly: i16,
    thumb_rx: i16,
    thumb_ry: i16,
}

#[repr(C)]
#[derive(Default)]
struct XInputState {
    packet_number: u32,
    gamepad: XInputGamepad,
}

type XInputGetStateFn = unsafe extern "system" fn(u32, *mut XInputState) -> u32;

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
    fn SetThreadExecutionState(es_flags: u32) -> u32;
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
        security_attributes: *const c_void,
        manual_reset: i32,
        initial_state: i32,
        name: *const u16,
    ) -> isize;
    fn WriteFile(
        file: *mut c_void,
        buffer: *const u8,
        bytes_to_write: u32,
        bytes_written: *mut u32,
        overlapped: *mut c_void,
    ) -> i32;
    fn GetOverlappedResult(
        file: *mut c_void,
        overlapped: *mut Overlapped,
        bytes_transferred: *mut u32,
        wait: i32,
    ) -> i32;
    fn CancelIoEx(file: *mut c_void, overlapped: *mut Overlapped) -> i32;
    fn WaitForSingleObject(handle: isize, milliseconds: u32) -> u32;
    fn GetLastError() -> u32;
    fn CloseHandle(handle: *mut c_void) -> i32;
    fn LoadLibraryW(lib_file_name: *const u16) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, proc_name: *const u8) -> *mut c_void;
}

#[link(name = "hid")]
extern "system" {
    fn HidD_GetHidGuid(hid_guid: *mut Guid);
    fn HidD_GetPreparsedData(hid_device_object: *mut c_void, preparsed_data: *mut *mut c_void) -> u8;
    fn HidD_FreePreparsedData(preparsed_data: *mut c_void) -> u8;
    fn HidP_GetCaps(preparsed_data: *mut c_void, capabilities: *mut HidpCaps) -> i32;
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

/// Classifies a Windows HID device interface path as a real Bluetooth
/// PlayStation controller, rejecting USB wired pads and virtual software pads.
pub(crate) fn classify_bt_ps_pad(path: &str) -> Option<PsBtKind> {
    let lower = path.to_ascii_lowercase();
    if !lower.contains("{00001124") {
        return None;
    }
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
    if ["pid_05c4", "pid&05c4", "pid_09cc", "pid&09cc"]
        .iter()
        .any(|pid| lower.contains(pid))
    {
        return Some(PsBtKind::DualShock4);
    }
    if ["pid_0ce6", "pid&0ce6", "pid_0df2", "pid&0df2"]
        .iter()
        .any(|pid| lower.contains(pid))
    {
        return Some(PsBtKind::DualSense);
    }
    None
}

fn build_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0u32;
    while i < 256 {
        let mut c = i;
        let mut k = 0;
        while k < 8 {
            c = if (c & 1) != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        table[i as usize] = c;
        i += 1;
    }
    table
}

/// Standard IEEE CRC-32 seeded with Bluetooth HID output report header byte `0xA2`.
pub(crate) fn crc32_bt_output(data: &[u8]) -> u32 {
    static TABLE: OnceLock<[u32; 256]> = OnceLock::new();
    let table = TABLE.get_or_init(build_crc_table);
    let mut crc = 0xFFFF_FFFFu32;
    // Seed with Bluetooth DATA | OUTPUT transaction header byte (0xA2).
    crc = table[((crc ^ 0xA2) & 0xFF) as usize] ^ (crc >> 8);
    for &b in data {
        crc = table[((crc ^ b as u32) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

/// No-op Bluetooth output report `0x11` for DualShock 4.
/// Leaves rumble, lightbar RGB, blink timers, and audio untouched (`audio = 0`,
/// `valid_flag0 = 0`, `valid_flag1 = 0`).
pub(crate) fn build_ds4_bt_keepalive(report_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; report_len.max(78)];
    buf[0] = 0x11; // DS4 Bluetooth Output Report ID
    buf[1] = 0xC0; // HID | CRC32, default poll interval
    buf[2] = 0x00; // audio control = 0 (avoids clone beep bug)
    buf[3] = 0x00; // valid_flag0 = 0 (rumble/LED/blink untouched)
    buf[4] = 0x00; // valid_flag1 = 0
    let crc = crc32_bt_output(&buf[..74]);
    buf[74..78].copy_from_slice(&crc.to_le_bytes());
    buf
}

/// No-op Bluetooth output report `0x31` for DualSense / DualSense Edge.
/// Leaves rumble, adaptive triggers, lightbar, player LEDs, and mute LED untouched.
pub(crate) fn build_dualsense_bt_keepalive(report_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; report_len.max(78)];
    buf[0] = 0x31; // DualSense Bluetooth Output Report ID
    buf[1] = 0x00;
    buf[2] = 0x10; // HID data tag (matches syshelper.cs)
    buf[3] = 0x00; // valid_flag0 = 0 (rumble/triggers untouched)
    buf[4] = 0x00; // valid_flag1 = 0 (LEDs untouched)
    let crc = crc32_bt_output(&buf[..74]);
    buf[74..78].copy_from_slice(&crc.to_le_bytes());
    buf
}

/// Locale-independent parser for `powercfg /query` USB Selective Suspend output.
/// Checks the hex values from the last two non-empty lines (Current AC / Current DC indices).
/// Returns `Some(true)` if either AC or DC is non-zero (enabled), `Some(false)` if both are `0`.
pub(crate) fn parse_usb_suspend_output(out: &str) -> Option<bool> {
    let mut tail: Vec<&str> = out
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .rev()
        .take(2)
        .collect();
    if tail.len() < 2 {
        return None;
    }
    tail.reverse();
    let parse_hex = |line: &str| -> Option<u32> {
        let pos = line.rfind("0x").or_else(|| line.rfind("0X"))?;
        let hex_digits: String = line[pos + 2..]
            .chars()
            .take_while(|c| c.is_ascii_hexdigit())
            .collect();
        if hex_digits.is_empty() {
            return None;
        }
        u32::from_str_radix(&hex_digits, 16).ok()
    };
    let ac = parse_hex(tail[0])?;
    let dc = parse_hex(tail[1])?;
    Some(ac != 0 || dc != 0)
}

/* ---------------- Win32 HID & XInput probes ---------------- */

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn enumerate_bt_ps_pads() -> Vec<(String, PsBtKind)> {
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
            let path_bytes = &buf[4..];
            let wide: Vec<u16> = path_bytes
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&ch| ch != 0)
                .collect();
            let path = String::from_utf16_lossy(&wide);
            if let Some(kind) = classify_bt_ps_pad(&path) {
                pads.push((path, kind));
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    pads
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
    let mut written = 0u32;
    let ok = WriteFile(
        handle,
        buf.as_ptr(),
        buf.len() as u32,
        &mut written,
        &mut ov as *mut Overlapped as *mut c_void,
    );
    let success = if ok != 0 {
        true
    } else if GetLastError() == ERROR_IO_PENDING {
        match WaitForSingleObject(event, timeout_ms) {
            WAIT_OBJECT_0 => GetOverlappedResult(handle, &mut ov, &mut written, 0) != 0,
            _ => {
                let _ = CancelIoEx(handle, &mut ov);
                let _ = GetOverlappedResult(handle, &mut ov, &mut written, 1);
                false
            }
        }
    } else {
        false
    };
    CloseHandle(event as *mut c_void);
    success
}

fn send_bt_ps_keepalive(path: &str, kind: PsBtKind) -> bool {
    let wide = to_wide_null(path);
    let invalid = -1isize as *mut c_void;
    unsafe {
        let handle = CreateFileW(
            wide.as_ptr(),
            GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            ptr::null_mut(),
            OPEN_EXISTING,
            FILE_FLAG_OVERLAPPED,
            ptr::null_mut(),
        );
        if handle.is_null() || handle == invalid {
            return false;
        }
        let mut pre: *mut c_void = ptr::null_mut();
        let mut output_len = 0usize;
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
                output_len = caps.output_report_byte_length as usize;
            }
            HidD_FreePreparsedData(pre);
        }
        let ok = if output_len >= 78 {
            let report = match kind {
                PsBtKind::DualShock4 => build_ds4_bt_keepalive(output_len),
                PsBtKind::DualSense => build_dualsense_bt_keepalive(output_len),
            };
            write_report_timeout(handle, &report, BT_WRITE_TIMEOUT_MS)
        } else {
            false
        };
        CloseHandle(handle);
        ok
    }
}

fn xinput_get_state_fn() -> Option<XInputGetStateFn> {
    static FN_PTR: OnceLock<Option<usize>> = OnceLock::new();
    let ptr_val = (*FN_PTR.get_or_init(|| unsafe {
        for dll in ["xinput1_4.dll", "xinput1_3.dll"] {
            let wide = to_wide_null(dll);
            let module = LoadLibraryW(wide.as_ptr());
            if module.is_null() {
                continue;
            }
            let proc = GetProcAddress(module, b"XInputGetState\0".as_ptr());
            if !proc.is_null() {
                return Some(proc as usize);
            }
        }
        None
    }))?;
    Some(unsafe { std::mem::transmute::<usize, XInputGetStateFn>(ptr_val) })
}

/// Read-only check across XInput slots 0..4. Never calls `XInputSetState`.
fn any_xinput_connected() -> bool {
    let Some(get_state) = xinput_get_state_fn() else {
        return false;
    };
    for slot in 0..4u32 {
        let mut state = XInputState::default();
        if unsafe { get_state(slot, &mut state) } == 0 {
            return true;
        }
    }
    false
}

/* ---------------- Dedicated keepalive worker thread ---------------- */

struct WorkerState {
    app: Option<AppHandle>,
    handle: Option<JoinHandle<()>>,
}

struct Worker {
    enabled: AtomicBool,
    stop: AtomicBool,
    wake: Condvar,
    state: Mutex<WorkerState>,
}

static WORKER: OnceLock<Arc<Worker>> = OnceLock::new();

fn worker() -> &'static Arc<Worker> {
    WORKER.get_or_init(|| {
        Arc::new(Worker {
            enabled: AtomicBool::new(true),
            stop: AtomicBool::new(false),
            wake: Condvar::new(),
            state: Mutex::new(WorkerState {
                app: None,
                handle: None,
            }),
        })
    })
}

fn set_wake_lock(active: bool, held: &mut bool) {
    if active && !*held {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED);
        }
        *held = true;
    } else if !active && *held {
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS);
        }
        *held = false;
    }
}

fn run_tick(app: &AppHandle, wake_lock_held: &mut bool) {
    let bt_pads = enumerate_bt_ps_pads();
    let xinput_connected = any_xinput_connected();
    let game_or_cloud_running =
        !launcher(app).monitor.is_empty() || crate::cloudgaming::any_running();
    let launcher_visible = !crate::games::main_minimized(app);
    let passthrough_on = launcher(app).controller.enabled.load(Ordering::SeqCst);

    if game_or_cloud_running || launcher_visible {
        for (path, kind) in &bt_pads {
            if *kind == PsBtKind::DualSense && passthrough_on {
                continue;
            }
            let _ = send_bt_ps_keepalive(path, *kind);
        }
    }

    let need_wake = !bt_pads.is_empty() || xinput_connected || game_or_cloud_running;
    set_wake_lock(need_wake, wake_lock_held);
}

fn worker_loop(w: Arc<Worker>) {
    let mut wake_lock_held = false;
    loop {
        let app_opt = {
            let mut st = w.state.lock().unwrap();
            while !w.stop.load(Ordering::SeqCst) && !w.enabled.load(Ordering::SeqCst) {
                set_wake_lock(false, &mut wake_lock_held);
                st = w.wake.wait(st).unwrap();
            }
            if w.stop.load(Ordering::SeqCst) {
                break;
            }
            st.app.clone()
        };

        if let Some(app) = app_opt {
            run_tick(&app, &mut wake_lock_held);
        }

        let st = w.state.lock().unwrap();
        if w.stop.load(Ordering::SeqCst) {
            break;
        }
        if w.enabled.load(Ordering::SeqCst) {
            let _ = w.wake.wait_timeout(st, KEEPALIVE_INTERVAL).unwrap();
        }
    }
    set_wake_lock(false, &mut wake_lock_held);
}

pub fn start(app: &AppHandle) {
    let w = worker();
    let enabled = setting(app, "keepControllerAwake") != false;
    let mut st = w.state.lock().unwrap();
    w.enabled.store(enabled, Ordering::SeqCst);
    w.stop.store(false, Ordering::SeqCst);
    st.app = Some(app.clone());
    if st.handle.is_none() {
        let w_clone = Arc::clone(w);
        st.handle = thread::Builder::new()
            .name("bt-keepalive".into())
            .stack_size(256 * 1024)
            .spawn(move || worker_loop(w_clone))
            .ok();
    }
    w.wake.notify_all();
}

pub fn apply(app: &AppHandle) {
    let w = worker();
    let enabled = setting(app, "keepControllerAwake") != false;
    let _st = w.state.lock().unwrap();
    w.enabled.store(enabled, Ordering::SeqCst);
    w.wake.notify_all();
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

/* ---------------- Windows Bluetooth Power Management ---------------- */

fn encode_ps_utf16le(script: &str) -> String {
    let mut bytes = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    BASE64.encode(bytes)
}

fn query_usb_suspend_blocking() -> Option<bool> {
    let output = Command::new("powercfg")
        .args([
            "/query",
            "SCHEME_CURRENT",
            USB_SUBGROUP_GUID,
            USB_SELECTIVE_SUSPEND_GUID,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    parse_usb_suspend_output(&text)
}

const QUERY_BT_POWER_SCRIPT: &str = r#"
try {
  $btPrefixes = @(Get-PnpDevice -Class Bluetooth -ErrorAction SilentlyContinue | ForEach-Object {
    $id = $_.InstanceId
    if ($id -match '^(USB\\VID_[0-9A-F]{4}&PID_[0-9A-F]{4}|PCI\\VEN_[0-9A-F]{4}&DEV_[0-9A-F]{4})') {
      $matches[1]
    }
  } | Sort-Object -Unique)
  $items = Get-CimInstance -Namespace root\wmi -ClassName MSPower_DeviceEnable -ErrorAction Stop | Where-Object {
    $n = $_.InstanceName
    $match = ($n -match '^BTHENUM\\\{00001124' -or $n -match '^BTHLEDEVICE\\\{00001812' -or $n -match '^USB\\ROOT_HUB' -or $n -match '^BTH\\')
    if (-not $match) {
      foreach ($p in $btPrefixes) {
        if ($n.StartsWith($p, [System.StringComparison]::OrdinalIgnoreCase)) {
          $match = $true
          break
        }
      }
    }
    $match -and $_.Enable -eq $true
  }
  Write-Output (@($items).Count)
} catch {
  Write-Output -1
}
"#;

const OPTIMIZE_BT_POWER_SCRIPT: &str = r#"
$ErrorActionPreference = 'Stop'
& powercfg.exe /setacvalueindex SCHEME_CURRENT 2a737441-1930-4402-8d77-b2bebba308a3 48e6b7a6-50f5-4782-a5d4-53bb8f07e226 0
& powercfg.exe /setdcvalueindex SCHEME_CURRENT 2a737441-1930-4402-8d77-b2bebba308a3 48e6b7a6-50f5-4782-a5d4-53bb8f07e226 0
& powercfg.exe /setactive SCHEME_CURRENT
$btPrefixes = @(Get-PnpDevice -Class Bluetooth -ErrorAction SilentlyContinue | ForEach-Object {
  $id = $_.InstanceId
  if ($id -match '^(USB\\VID_[0-9A-F]{4}&PID_[0-9A-F]{4}|PCI\\VEN_[0-9A-F]{4}&DEV_[0-9A-F]{4})') {
    $matches[1]
  }
} | Sort-Object -Unique)
$items = Get-CimInstance -Namespace root\wmi -ClassName MSPower_DeviceEnable -ErrorAction Stop | Where-Object {
  $n = $_.InstanceName
  $match = ($n -match '^BTHENUM\\\{00001124' -or $n -match '^BTHLEDEVICE\\\{00001812' -or $n -match '^USB\\ROOT_HUB' -or $n -match '^BTH\\')
  if (-not $match) {
    foreach ($p in $btPrefixes) {
      if ($n.StartsWith($p, [System.StringComparison]::OrdinalIgnoreCase)) {
        $match = $true
        break
      }
    }
  }
  $match -and $_.Enable -eq $true
}
foreach ($item in @($items)) {
  Set-CimInstance -InputObject $item -Property @{ Enable = $false } -ErrorAction SilentlyContinue | Out-Null
}
"#;

fn query_bt_power_save_count_blocking() -> Option<i64> {
    let encoded = encode_ps_utf16le(QUERY_BT_POWER_SCRIPT);
    let output = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-EncodedCommand",
            &encoded,
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let value: i64 = text.trim().lines().last()?.trim().parse().ok()?;
    if value < 0 {
        None
    } else {
        Some(value)
    }
}

pub async fn bt_power_status() -> Value {
    let (usb_suspend_active, bt_power_save_count) = tokio::task::spawn_blocking(|| {
        (
            query_usb_suspend_blocking(),
            query_bt_power_save_count_blocking(),
        )
    })
    .await
    .unwrap_or((None, None));
    let optimized = usb_suspend_active == Some(false) && bt_power_save_count == Some(0);
    json!({
        "usbSuspendActive": usb_suspend_active,
        "btPowerSaveCount": bt_power_save_count,
        "optimized": optimized,
    })
}

pub async fn optimize_bt_power() -> Result<Value, String> {
    let ok = tokio::task::spawn_blocking(|| {
        let encoded = encode_ps_utf16le(OPTIMIZE_BT_POWER_SCRIPT);
        let launcher_cmd = format!(
            "try {{ $p = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList '-NoProfile','-NonInteractive','-ExecutionPolicy','Bypass','-EncodedCommand','{encoded}'; exit $p.ExitCode }} catch {{ exit 1 }}"
        );
        Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-WindowStyle",
                "Hidden",
                "-Command",
                &launcher_cmd,
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    })
    .await
    .map_err(|e| e.to_string())?;

    if !ok {
        return Err(
            "Administrator permission is required to change Windows Bluetooth power settings."
                .into(),
        );
    }
    Ok(bt_power_status().await)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classify_bt_ps_pad_filters_correctly() {
        let ds4_v2_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#a&335d3682&37&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4_v1_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&05c4#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let dualsense_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let edge_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0df2#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let ds4_usb = r"\\?\hid#vid_054c&pid_09cc#6&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let virtual_viiper = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&0ce6#viiper&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let virtual_root = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002054c_pid&09cc#root#0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        let xbox_bt = r"\\?\hid#{00001124-0000-1000-8000-00805f9b34fb}_vid&0002045e_pid&0b13#a&1234&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}";

        assert_eq!(classify_bt_ps_pad(ds4_v2_bt), Some(PsBtKind::DualShock4));
        assert_eq!(classify_bt_ps_pad(ds4_v1_bt), Some(PsBtKind::DualShock4));
        assert_eq!(classify_bt_ps_pad(dualsense_bt), Some(PsBtKind::DualSense));
        assert_eq!(classify_bt_ps_pad(edge_bt), Some(PsBtKind::DualSense));
        assert_eq!(classify_bt_ps_pad(ds4_usb), None);
        assert_eq!(classify_bt_ps_pad(virtual_viiper), None);
        assert_eq!(classify_bt_ps_pad(virtual_root), None);
        assert_eq!(classify_bt_ps_pad(xbox_bt), None);
    }

    #[test]
    fn crc32_bt_output_matches_reference_seed_a2() {
        // Known reference: CRC-32 of [0xA2, 0x31, 0x00, 0x10].
        let mut expected = 0xFFFF_FFFFu32;
        for b in [0xA2u8, 0x31, 0x00, 0x10] {
            expected ^= b as u32;
            for _ in 0..8 {
                expected = if (expected & 1) != 0 {
                    0xEDB8_8320 ^ (expected >> 1)
                } else {
                    expected >> 1
                };
            }
        }
        assert_eq!(crc32_bt_output(&[0x31, 0x00, 0x10]), !expected);
    }

    #[test]
    fn build_keepalive_packets_are_noop_and_crc_valid() {
        let ds4 = build_ds4_bt_keepalive(78);
        assert_eq!(ds4.len(), 78);
        assert_eq!(ds4[0], 0x11);
        assert_eq!(ds4[1], 0xC0);
        assert_eq!(ds4[2], 0x00);
        assert_eq!(ds4[3], 0x00);
        assert_eq!(ds4[4], 0x00);
        assert!(ds4[5..74].iter().all(|&b| b == 0));
        assert_eq!(
            u32::from_le_bytes([ds4[74], ds4[75], ds4[76], ds4[77]]),
            crc32_bt_output(&ds4[..74])
        );

        let ds = build_dualsense_bt_keepalive(142);
        assert_eq!(ds.len(), 142);
        assert_eq!(ds[0], 0x31);
        assert_eq!(ds[1], 0x00);
        assert_eq!(ds[2], 0x10);
        assert_eq!(ds[3], 0x00);
        assert_eq!(ds[4], 0x00);
        assert!(ds[5..74].iter().all(|&b| b == 0));
        assert!(ds[78..].iter().all(|&b| b == 0));
        assert_eq!(
            u32::from_le_bytes([ds[74], ds[75], ds[76], ds[77]]),
            crc32_bt_output(&ds[..74])
        );
    }

    #[test]
    fn parse_usb_suspend_output_handles_pt_br_and_en() {
        let pt_enabled = "\
GUID do Esquema de Energia: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado)
    Índice de Configurações de Correntes Alternadas Atuais: 0x00000001
    Índice de Configurações de Correntes Contínuas Atuais: 0x00000001
";
        let pt_disabled = "\
GUID do Esquema de Energia: 381b4222-f694-41f0-9685-ff5bb260df2e  (Equilibrado)
    Índice de Configurações de Correntes Alternadas Atuais: 0x00000000
    Índice de Configurações de Correntes Contínuas Atuais: 0x00000000
";
        let en_dc_only = "\
Power Scheme GUID: 381b4222-f694-41f0-9685-ff5bb260df2e  (Balanced)
    Current AC Power Setting Index: 0x00000000
    Current DC Power Setting Index: 0x00000001
";
        assert_eq!(parse_usb_suspend_output(pt_enabled), Some(true));
        assert_eq!(parse_usb_suspend_output(pt_disabled), Some(false));
        assert_eq!(parse_usb_suspend_output(en_dc_only), Some(true));
        assert_eq!(parse_usb_suspend_output("invalid output"), None);
    }
}
