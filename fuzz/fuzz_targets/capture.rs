//! Receipt packages (`.kuitti`). Whatever decodes must also survive a round trip.
#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(capture) = kirja_capture::Capture::decode(data) {
        let _ = capture.to_staged_input("fy", "MU");
        if let Some(trip) = &capture.trip {
            let _ = trip.calculate();
        }
        let again = capture.encode().expect("decoded package encodes");
        assert_eq!(kirja_capture::Capture::decode(&again).unwrap(), capture);
    }
});
