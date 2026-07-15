// Minimal audible cues via kernel32 Beep — no extra dependency.
#[link(name = "kernel32")]
extern "system" {
    fn Beep(dwFreq: u32, dwDuration: u32) -> i32;
}

fn beep(freq: u32, ms: u32) {
    unsafe {
        Beep(freq, ms);
    }
}

pub fn start(enabled: bool) {
    if enabled {
        beep(880, 60);
    }
}

pub fn done(enabled: bool) {
    if enabled {
        beep(1320, 70);
    }
}

pub fn error(enabled: bool) {
    if enabled {
        // Two low beeps — clearly "failed", distinct from the single done beep.
        beep(300, 180);
        beep(300, 180);
    }
}
