use std::{
    io, ptr,
    time::{Duration, Instant},
};

use koba_domain::shortcuts::{HeldKeys, VendorDecoder, VendorEvent, letter_bit};
use tokio::sync::mpsc;
use windows::{
    Win32::System::{
        Com::COINIT_MULTITHREADED,
        Ole::{
            SafeArrayAccessData, SafeArrayGetDim, SafeArrayGetElemsize, SafeArrayGetLBound,
            SafeArrayGetUBound, SafeArrayUnaccessData,
        },
        Variant::{VARIANT, VT_ARRAY, VT_UI1, VariantClear},
        Wmi::{
            IWbemClassObject, IWbemContext, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
            WBEM_GENERIC_FLAG_TYPE, WBEM_S_TIMEDOUT,
        },
    },
    core::{BSTR, w},
};
use windows_sys::Win32::{
    System::StationsAndDesktops::{CloseDesktop, DESKTOP_READOBJECTS, OpenInputDesktop},
    UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU,
        VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN, VK_SHIFT,
    },
};

use crate::native_com::Apartment;

pub enum Input {
    Started,
    Event(VendorEvent),
}

#[allow(unsafe_code)]
pub fn subscribe(events: mpsc::Sender<Input>) -> io::Result<()> {
    let apartment = Apartment::enter(COINIT_MULTITHREADED).map_err(io::Error::other)?;
    let services = apartment.wmi("ROOT\\WMI").map_err(io::Error::other)?;
    // The WMI enumerator receives only the qualified vendor event class.
    let input = unsafe {
        services.ExecNotificationQuery(
            &BSTR::from("WQL"),
            &BSTR::from("SELECT * FROM HID_EVENT20"),
            WBEM_GENERIC_FLAG_TYPE(WBEM_FLAG_FORWARD_ONLY.0 | WBEM_FLAG_RETURN_IMMEDIATELY.0),
            None::<&IWbemContext>,
        )
    }
    .map_err(io::Error::other)?;
    if events.try_send(Input::Started).is_err() {
        return Ok(());
    }
    let start = Instant::now();
    let mut decoder = VendorDecoder::default();
    while !events.is_closed() {
        let mut result = [None];
        let mut count = 0;
        // A bounded enumeration wait allows the native subscription to stop on teardown.
        let received = unsafe { input.Next(500, &mut result, &mut count) };
        received.ok().map_err(io::Error::other)?;
        if received.0 == WBEM_S_TIMEDOUT.0 && count == 0 {
            continue;
        }
        let [Some(event)] = result else {
            return Err(io::Error::other("vendor input subscription ended"));
        };
        let held = capture();
        let at: Duration = start.elapsed();
        if let Some(packet) = payload(&event)
            && let Some(notification) = decoder.consume(&packet, at, held)
            && let Err(error) = events.try_send(Input::Event(notification))
        {
            if matches!(error, mpsc::error::TrySendError::Full(_)) {
                return Err(io::Error::other("vendor input delivery overflow"));
            }
            return Ok(());
        }
    }
    Ok(())
}

#[allow(unsafe_code)]
pub fn capture() -> Option<HeldKeys> {
    // Check access to the actual input desktop before interpreting a zero key state.
    let desktop = unsafe { OpenInputDesktop(0, 0, DESKTOP_READOBJECTS) };
    if desktop.is_null() {
        return None;
    }
    unsafe { CloseDesktop(desktop) };
    Some(held_keys(|key| unsafe {
        GetAsyncKeyState(i32::from(key)) < 0
    }))
}

fn held_keys(is_down: impl Fn(u16) -> bool) -> HeldKeys {
    let mut held = HeldKeys::default();
    // 0xff marks unmapped input. On the qualified RedmiBook it is down during both Mi reports.
    for key in 1..0xff {
        if !is_down(key) {
            continue;
        }
        match key {
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => held.control = true,
            VK_MENU | VK_LMENU | VK_RMENU => held.alt = true,
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => held.shift = true,
            VK_LWIN | VK_RWIN => held.super_key = true,
            _ => match letter_bit(key as u8) {
                Some(letter) => held.letters |= letter,
                None => held.other = true,
            },
        }
    }
    held
}

#[derive(Default)]
struct Property(VARIANT);

impl Drop for Property {
    #[allow(unsafe_code)]
    fn drop(&mut self) {
        let _ = unsafe { VariantClear(&mut self.0) };
    }
}

#[allow(unsafe_code)]
fn payload(event: &IWbemClassObject) -> Option<[u8; 32]> {
    let mut value = Property::default();
    // EventDetail is a byte SAFEARRAY, owned by the property until the copy completes.
    unsafe {
        event
            .Get(w!("EventDetail"), 0, &mut value.0, None, None)
            .ok()?;
        let fields = &*value.0.Anonymous.Anonymous;
        if fields.vt.0 != VT_ARRAY.0 | VT_UI1.0 {
            return None;
        }
        let array = fields.Anonymous.parray;
        if array.is_null() || SafeArrayGetDim(array) != 1 || SafeArrayGetElemsize(array) != 1 {
            return None;
        }
        let lower = SafeArrayGetLBound(array, 1).ok()?;
        let upper = SafeArrayGetUBound(array, 1).ok()?;
        if i64::from(upper) - i64::from(lower) + 1 != 32 {
            return None;
        }
        let mut data = ptr::null_mut();
        SafeArrayAccessData(array, &mut data).ok()?;
        let mut packet = [0; 32];
        if !data.is_null() {
            ptr::copy_nonoverlapping(data.cast(), packet.as_mut_ptr(), packet.len());
        }
        SafeArrayUnaccessData(array).ok()?;
        (!data.is_null()).then_some(packet)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_F12, VK_TAB};

    #[test]
    fn mi_accepts_unmapped_input_but_rejects_real_extra_keys() {
        let decode_mi = |extra_key| {
            let held = Some(held_keys(|key| key == 0xff || Some(key) == extra_key));
            let mut decoder = VendorDecoder::default();
            let mut report = [0; 32];
            report[..3].copy_from_slice(&[1, 0x18, 1]);
            assert_eq!(decoder.consume(&report, Duration::ZERO, held), None);
            report[1] = 0x19;
            decoder.consume(&report, Duration::from_millis(155), held)
        };

        assert_eq!(decode_mi(None), Some(VendorEvent::MiButton));
        for key in [VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_TAB, VK_F12] {
            assert_eq!(decode_mi(Some(key)), None);
        }
    }
}
