//! Finger distance on a precision touchpad. Windows tells an app about a pinch only in coarse wheel notches, so once
//! it has recognised one, the true distance of the two fingers is read from the touchpad's own reports.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::Win32::Devices::HumanInterfaceDevice::{
    HidP_GetUsageValue, HidP_GetUsages, HidP_GetValueCaps, HidP_Input, HIDP_STATUS_SUCCESS, HIDP_VALUE_CAPS, PHIDP_PREPARSED_DATA,
};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM};
use windows::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, RegisterRawInputDevices, HRAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDI_PREPARSEDDATA, RID_INPUT,
    RIM_TYPEHID,
};

const PAGE_DIGITIZER: u16 = 0x0D;
const PAGE_GENERIC: u16 = 0x01;
const USAGE_TOUCHPAD: u16 = 0x05;
const USAGE_TIP: u16 = 0x42;
const USAGE_ID: u16 = 0x51;
const USAGE_COUNT: u16 = 0x54;
const USAGE_X: u16 = 0x30;
const USAGE_Y: u16 = 0x31;

/// Fingers that were not reported for this long are gone.
const LOST_S: f64 = 0.12;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Finger {
    pub id: u32,
    pub down: bool,
    pub x: f32,
    pub y: f32,
}

/// The two fingers of a pinch.
#[derive(Default)]
struct Tracker {
    fingers: Vec<(Finger, f64)>,
    /// The pair that is measured and its last distance.
    pair: Option<(u32, u32, f32)>,
    on: bool,
}

impl Tracker {
    /// New places of the fingers. While a pinch runs: how many times farther apart they are than before.
    fn frame(&mut self, seen: &[Finger], now: f64) -> Option<f32> {
        for f in seen {
            self.fingers.retain(|(g, _)| g.id != f.id);
            if f.down {
                self.fingers.push((*f, now));
            }
        }
        self.fingers.retain(|(_, at)| now - at < LOST_S);
        if self.fingers.len() < 2 {
            (self.pair, self.on) = (None, false);
            return None;
        }
        let mut v: Vec<Finger> = self.fingers.iter().map(|f| f.0).collect();
        v.sort_by_key(|f| f.id);
        let d = (v[0].x - v[1].x).hypot(v[0].y - v[1].y).max(1e-3);
        let last = self.pair.replace((v[0].id, v[1].id, d));
        match last {
            Some((a, b, l)) if self.on && (a, b) == (v[0].id, v[1].id) => Some(d / l).filter(|r| (*r - 1.0).abs() > 1e-5),
            _ => None,
        }
    }

    /// Windows says that a pinch runs. False when the fingers are not known, then its notches must do.
    fn begin(&mut self, now: f64) -> bool {
        self.on = self.pair.is_some() && self.fingers.iter().filter(|(_, at)| now - at < LOST_S).count() >= 2;
        self.on
    }
}

/// What has to be known about a touchpad to read its reports.
struct Device {
    preparsed: Vec<u64>,
    /// One link collection per finger.
    slots: Vec<u16>,
    /// Steps of the sensor to a true length, so that both directions count the same.
    unit: (f32, f32),
    /// Fingers still to come in the next reports of this frame.
    rest: u32,
    frame: Vec<Finger>,
}

impl Device {
    fn open(h: HANDLE) -> Option<Device> {
        let mut size = 0u32;
        unsafe { GetRawInputDeviceInfoW(Some(h), RIDI_PREPARSEDDATA, None, &mut size) };
        if size == 0 {
            return None;
        }
        let mut preparsed = vec![0u64; (size as usize).div_ceil(8)];
        let got = unsafe { GetRawInputDeviceInfoW(Some(h), RIDI_PREPARSEDDATA, Some(preparsed.as_mut_ptr() as *mut c_void), &mut size) };
        if got == u32::MAX || got == 0 {
            return None;
        }
        Device::new(preparsed)
    }

    fn new(preparsed: Vec<u64>) -> Option<Device> {
        let mut caps = vec![HIDP_VALUE_CAPS::default(); 128];
        let mut n = caps.len() as u16;
        let data = PHIDP_PREPARSED_DATA(preparsed.as_ptr() as isize);
        if unsafe { HidP_GetValueCaps(HidP_Input, caps.as_mut_ptr(), &mut n, data) } != HIDP_STATUS_SUCCESS {
            return None;
        }
        let (mut slots, mut unit) = (Vec::new(), (1.0, 1.0));
        for c in &caps[..n as usize] {
            let usage = unsafe { if c.IsRange { c.Anonymous.Range.UsageMin } else { c.Anonymous.NotRange.Usage } };
            let scale = || {
                let (l, p) = ((c.LogicalMax - c.LogicalMin) as f32, (c.PhysicalMax - c.PhysicalMin) as f32);
                if l > 0.0 && p > 0.0 { p / l } else { 1.0 }
            };
            match (c.UsagePage, usage) {
                (PAGE_DIGITIZER, USAGE_ID) => slots.push(c.LinkCollection),
                (PAGE_GENERIC, USAGE_X) => unit.0 = scale(),
                (PAGE_GENERIC, USAGE_Y) => unit.1 = scale(),
                _ => {}
            }
        }
        slots.sort_unstable();
        slots.dedup();
        (!slots.is_empty()).then_some(Device { preparsed, slots, unit, rest: 0, frame: Vec::new() })
    }

    fn data(&self) -> PHIDP_PREPARSED_DATA {
        PHIDP_PREPARSED_DATA(self.preparsed.as_ptr() as isize)
    }

    fn value(&self, report: &[u8], link: u16, page: u16, usage: u16) -> Option<u32> {
        let mut v = 0u32;
        let r = unsafe { HidP_GetUsageValue(HidP_Input, page, Some(link), usage, &mut v, self.data(), report) };
        (r == HIDP_STATUS_SUCCESS).then_some(v)
    }

    fn tip(&self, report: &mut [u8], link: u16) -> bool {
        let (mut list, mut n) = ([0u16; 8], 8u32);
        let r = unsafe { HidP_GetUsages(HidP_Input, PAGE_DIGITIZER, Some(link), list.as_mut_ptr(), &mut n, self.data(), report) };
        r == HIDP_STATUS_SUCCESS && list[..(n as usize).min(8)].contains(&USAGE_TIP)
    }

    /// One report. The fingers are complete when the last report of a frame is in.
    fn read(&mut self, report: &mut [u8]) -> Option<Vec<Finger>> {
        // Only the first report of a frame tells how many fingers follow.
        match self.value(report, 0, PAGE_DIGITIZER, USAGE_COUNT)? {
            0 if self.rest == 0 => return None,
            0 => {}
            n => {
                self.rest = n;
                self.frame.clear();
            }
        }
        for i in 0..self.slots.len().min(self.rest as usize) {
            let link = self.slots[i];
            self.rest -= 1;
            let (Some(id), Some(x), Some(y)) = (
                self.value(report, link, PAGE_DIGITIZER, USAGE_ID),
                self.value(report, link, PAGE_GENERIC, USAGE_X),
                self.value(report, link, PAGE_GENERIC, USAGE_Y),
            ) else {
                continue;
            };
            let down = self.tip(report, link);
            self.frame.push(Finger { id, down, x: x as f32 * self.unit.0, y: y as f32 * self.unit.1 });
        }
        (self.rest == 0).then(|| std::mem::take(&mut self.frame))
    }
}

#[derive(Default)]
pub struct Touchpad {
    devices: HashMap<isize, Option<Device>>,
    pinch: Tracker,
    buf: Vec<u64>,
}

impl Touchpad {
    /// Reports come to `hwnd` while it is in front; the normal mouse messages stay as they are.
    pub fn listen(hwnd: HWND) {
        let d = RAWINPUTDEVICE { usUsagePage: PAGE_DIGITIZER, usUsage: USAGE_TOUCHPAD, hwndTarget: hwnd, ..Default::default() };
        let _ = unsafe { RegisterRawInputDevices(&[d], std::mem::size_of::<RAWINPUTDEVICE>() as u32) };
    }

    /// A notch of a pinch came from Windows. True when the fingers are followed here and the notch is not needed.
    pub fn begin(&mut self, now: f64) -> bool {
        self.pinch.begin(now)
    }

    /// WM_INPUT. While a pinch runs: how many times farther apart the fingers are than at the last report.
    pub fn input(&mut self, l: LPARAM, now: f64) -> Option<f32> {
        const HEAD: usize = std::mem::size_of::<RAWINPUTHEADER>();
        let h = HRAWINPUT(l.0 as *mut c_void);
        let mut size = 0u32;
        unsafe { GetRawInputData(h, RID_INPUT, None, &mut size, HEAD as u32) };
        let total = size as usize;
        if total < HEAD + 8 || total > 64 * 1024 {
            return None;
        }
        self.buf.resize(total.div_ceil(8), 0);
        let got = unsafe { GetRawInputData(h, RID_INPUT, Some(self.buf.as_mut_ptr() as *mut c_void), &mut size, HEAD as u32) };
        if got != total as u32 {
            return None;
        }
        // The buffer is 8-aligned and holds the header, two lengths and then the reports.
        let head = unsafe { *(self.buf.as_ptr() as *const RAWINPUTHEADER) };
        if head.dwType != RIM_TYPEHID.0 {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts_mut(self.buf.as_mut_ptr() as *mut u8, total) };
        let word = |b: &[u8], at: usize| u32::from_ne_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
        let (len, count) = (word(bytes, HEAD), word(bytes, HEAD + 4));
        if len == 0 {
            return None;
        }
        let dev = self.devices.entry(head.hDevice.0 as isize).or_insert_with(|| Device::open(head.hDevice)).as_mut()?;
        let mut ratio = 1.0f32;
        for report in bytes[HEAD + 8..].chunks_exact_mut(len).take(count) {
            if let Some(f) = dev.read(report) {
                ratio *= self.pinch.frame(&f, now).unwrap_or(1.0);
            }
        }
        Some(ratio).filter(|r| *r != 1.0 && r.is_finite())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Devices::HumanInterfaceDevice::{HidP_GetCaps, HidP_SetUsageValue, HidP_SetUsages, HIDP_CAPS};
    use windows::Win32::UI::Input::{GetRawInputDeviceList, RAWINPUTDEVICELIST};

    fn f(id: u32, x: f32, y: f32) -> Finger {
        Finger { id, down: true, x, y }
    }

    #[test]
    fn a_pinch_gives_the_true_change_of_the_distance() {
        let mut t = Tracker::default();
        // Two fingers that only rest or scroll change nothing.
        assert_eq!(t.frame(&[f(1, 0.0, 0.0), f(2, 100.0, 0.0)], 1.00), None);
        assert_eq!(t.frame(&[f(1, 0.0, 9.0), f(2, 104.0, 9.0)], 1.01), None);
        // Windows saw a pinch: from here on every change counts.
        assert!(t.begin(1.02));
        assert_eq!(t.frame(&[f(1, 0.0, 9.0), f(2, 130.0, 9.0)], 1.03), Some(1.25));
        assert_eq!(t.frame(&[f(1, 26.0, 9.0), f(2, 130.0, 9.0)], 1.04), Some(0.8));
        // A lifted finger ends it; two new ones start without a jump.
        assert_eq!(t.frame(&[Finger { down: false, ..f(1, 26.0, 9.0) }, f(2, 130.0, 9.0)], 1.05), None);
        assert!(!t.begin(1.06), "one finger is no pinch");
        assert_eq!(t.frame(&[f(2, 130.0, 9.0), f(3, 10.0, 9.0)], 1.07), None);
        // Fingers that are no longer reported are forgotten, the notches of Windows count then.
        assert!(!t.begin(2.0));
    }

    /// Writes reports in the form of the touchpad of this PC and reads them back. Passes without a touchpad.
    #[test]
    fn reports_of_a_real_touchpad_are_understood() {
        let mut n = 0u32;
        let size = std::mem::size_of::<RAWINPUTDEVICELIST>() as u32;
        unsafe { GetRawInputDeviceList(None, &mut n, size) };
        let mut list = vec![RAWINPUTDEVICELIST::default(); n as usize];
        unsafe { GetRawInputDeviceList(Some(list.as_mut_ptr()), &mut n, size) };
        for d in list.iter().filter(|d| d.dwType == RIM_TYPEHID) {
            let Some(mut dev) = Device::open(d.hDevice) else { continue };
            let mut caps = HIDP_CAPS::default();
            if unsafe { HidP_GetCaps(dev.data(), &mut caps) } != HIDP_STATUS_SUCCESS || (caps.UsagePage, caps.Usage) != (PAGE_DIGITIZER, USAGE_TOUCHPAD) {
                continue;
            }
            println!("touchpad: {} fingers per report, unit {:?}", dev.slots.len(), dev.unit);
            let want = [(3u32, 400u32, 300u32), (4, 900, 700)];
            let (per, data) = (dev.slots.len(), dev.data());
            let mut out = None;
            for (i, part) in want.chunks(per).enumerate() {
                let mut vc = vec![HIDP_VALUE_CAPS::default(); 128];
                let mut k = 128u16;
                let _ = unsafe { HidP_GetValueCaps(HidP_Input, vc.as_mut_ptr(), &mut k, data) };
                let id = vc[..k as usize].iter().find(|c| c.LinkCollection == dev.slots[0]).unwrap().ReportID;
                let mut rep = vec![0u8; caps.InputReportByteLength as usize];
                rep[0] = id;
                let mut set = |link: u16, page: u16, usage: u16, v: u32| {
                    let r = unsafe { HidP_SetUsageValue(HidP_Input, page, Some(link), usage, v, data, &mut rep) };
                    assert_eq!(r, HIDP_STATUS_SUCCESS, "{page:x} {usage:x}");
                };
                set(0, PAGE_DIGITIZER, USAGE_COUNT, if i == 0 { 2 } else { 0 });
                for (s, (id, x, y)) in part.iter().enumerate() {
                    set(dev.slots[s], PAGE_DIGITIZER, USAGE_ID, *id);
                    set(dev.slots[s], PAGE_GENERIC, USAGE_X, *x);
                    set(dev.slots[s], PAGE_GENERIC, USAGE_Y, *y);
                }
                for s in 0..part.len() {
                    let (mut tip, mut one) = ([USAGE_TIP], 1u32);
                    let r = unsafe { HidP_SetUsages(HidP_Input, PAGE_DIGITIZER, Some(dev.slots[s]), tip.as_mut_ptr(), &mut one, data, &rep) };
                    assert_eq!(r, HIDP_STATUS_SUCCESS);
                }
                out = dev.read(&mut rep);
            }
            let (ux, uy) = dev.unit;
            let want: Vec<Finger> = want.iter().map(|(id, x, y)| f(*id, *x as f32 * ux, *y as f32 * uy)).collect();
            assert_eq!(out, Some(want));
        }
    }
}
